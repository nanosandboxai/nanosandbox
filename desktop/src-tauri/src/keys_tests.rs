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
    assert_eq!(r.status().source("OPENROUTER_API_KEY"), KeySource::Stored);
    assert_eq!(r.lookup().value("GEMINI_API_KEY"), None);
    assert_eq!(r.status().source("GEMINI_API_KEY"), KeySource::Missing);
    assert!(!r.status().has("GEMINI_API_KEY"));
    assert!(r.status().stored("ANTHROPIC_API_KEY"));

    // Turning the import off forgets the shell's values.
    r.set_login_shell(Ok(HashMap::new()), false);
    assert_eq!(r.status().source("OPENAI_API_KEY"), KeySource::Stored);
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
    assert_eq!(r.status().source("GEMINI_API_KEY"), KeySource::Stored);
    assert!(r.remove("GEMINI_API_KEY").unwrap());
    assert!(!r.remove("GEMINI_API_KEY").unwrap());
    assert_eq!(r.status().source("GEMINI_API_KEY"), KeySource::Missing);
}

#[test]
fn save_to_store_copies_without_the_ui_seeing_the_value() {
    let r = resolver(&[("OPENAI_API_KEY", SECRET)]);
    r.save_to_store("OPENAI_API_KEY").unwrap();
    assert!(r.status().stored("OPENAI_API_KEY"));
    assert!(r
        .save_to_store("GEMINI_API_KEY")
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
    assert_eq!(row("ANTHROPIC_API_KEY").source, KeySource::Stored);
    assert!(row("ANTHROPIC_API_KEY").stored);
    assert!(row("ANTHROPIC_API_KEY")
        .used_by
        .contains(&"claude".to_string()));
    assert_eq!(row("OPENAI_API_KEY").source, KeySource::Environment);
    assert!(!row("OPENAI_API_KEY").stored);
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
    let vars = parse_env0(out, &known_keys().into_keys().collect());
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
    let vars = import_login_shell(&ok, LOGIN_SHELL_TIMEOUT, &catalog_names()).unwrap();
    assert_eq!(vars.keys().collect::<Vec<_>>(), vec!["OPENAI_API_KEY"]);

    let timeout = FakeShell(Err("/bin/zsh did not finish within 3 s".into()));
    let r = resolver(&[]);
    r.set_login_shell(
        import_login_shell(&timeout, LOGIN_SHELL_TIMEOUT, &catalog_names()),
        true,
    );
    let status = r.login_status();
    assert!(status.ran);
    assert!(status.imported.is_empty());
    assert_eq!(
        status.error.as_deref(),
        Some("/bin/zsh did not finish within 3 s")
    );

    let no_nul = FakeShell(Ok(with_marker(b"OPENAI_API_KEY=o\n")));
    assert!(
        import_login_shell(&no_nul, LOGIN_SHELL_TIMEOUT, &catalog_names())
            .unwrap_err()
            .contains("-0")
    );
    let no_marker = FakeShell(Ok(b"OPENAI_API_KEY=o\0".to_vec()));
    assert!(
        import_login_shell(&no_marker, LOGIN_SHELL_TIMEOUT, &catalog_names())
            .unwrap_err()
            .contains("did not print its environment")
    );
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
    let vars = import_login_shell(&noisy, LOGIN_SHELL_TIMEOUT, &catalog_names()).unwrap();
    assert_eq!(
        vars,
        HashMap::from([("OPENAI_API_KEY".to_string(), "o".to_string())])
    );
    // The real script prints exactly the marker the parser looks for.
    #[cfg(unix)]
    {
        let home = tempfile::tempdir().unwrap();
        let mut sh = Command::new("/bin/sh");
        sh.args(["-c", LOGIN_SHELL_SCRIPT])
            .env_clear()
            .env("HOME", home.path())
            .env("OPENAI_API_KEY", "o");
        let out = run_with_timeout(sh, Duration::from_secs(5)).unwrap();
        assert!(out.windows(ENV_MARKER.len()).any(|w| w == ENV_MARKER));
    }
}

/// Windows: the import reads this process's environment, in the login
/// shell's `marker; env -0` form.
#[test]
fn the_process_environment_reads_like_a_login_shell() {
    let vars = vec![
        ("OPENAI_API_KEY".into(), "o".into()),
        ("PATH".into(), r"C:\Windows;C:\Program Files\x".into()),
        ("ANTHROPIC_API_KEY".into(), "é-key".into()),
    ];
    let out = process_env0(vars.into_iter());
    assert!(out.starts_with(ENV_MARKER));
    let shell = FakeShell(Ok(out));
    let got = import_login_shell(&shell, LOGIN_SHELL_TIMEOUT, &catalog_names()).unwrap();
    assert_eq!(got.get("OPENAI_API_KEY").map(String::as_str), Some("o"));
    assert_eq!(
        got.get("ANTHROPIC_API_KEY").map(String::as_str),
        Some("é-key")
    );
    assert!(!got.contains_key("PATH"));
    #[cfg(windows)]
    {
        let real = LoginShell::from_env().run(LOGIN_SHELL_TIMEOUT).unwrap();
        assert!(real.starts_with(ENV_MARKER));
    }
}

/// Windows: a command that does not finish is killed at the timeout; a
/// failing one is reported.
#[cfg(windows)]
#[test]
fn run_with_timeout_kills_a_slow_command_on_windows() {
    let mut slow = Command::new("cmd");
    slow.args(["/c", "ping -n 30 127.0.0.1 >nul"]);
    let started = Instant::now();
    let err = run_with_timeout(slow, Duration::from_millis(300)).unwrap_err();
    assert!(err.contains("did not finish"), "{err}");
    assert!(started.elapsed() < Duration::from_secs(5));
    let mut failing = Command::new("cmd");
    failing.args(["/c", "exit 3"]);
    assert!(run_with_timeout(failing, Duration::from_secs(5))
        .unwrap_err()
        .contains("exited"));
}

/// An output over the cap is refused as soon as it is, also when the command
/// stays afterwards: it is killed. (The limit leaves room for a PowerShell that
/// starts slowly; what counts is that nobody waits for the command's end.)
#[test]
fn output_over_the_cap_ends_the_command() {
    let big = if cfg!(windows) {
        let mut c = Command::new("powershell");
        c.args([
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            "try { [Console]::Out.Write('0' * 3000000) } catch {}; Start-Sleep 300",
        ]);
        c
    } else {
        let mut c = Command::new("/bin/sh");
        c.args(["-c", "head -c 3000000 /dev/zero; sleep 300"]);
        c
    };
    let limit = Duration::from_secs(if cfg!(windows) { 120 } else { 10 });
    let started = Instant::now();
    let err = run_with_timeout(big, limit).unwrap_err();
    assert!(err.contains("more than 1024 KiB"), "{err}");
    assert!(started.elapsed() < limit);
}

/// Windows: a process the command started that keeps its output open is
/// not waited for, and dies with the command's job.
#[cfg(windows)]
#[test]
fn a_held_output_does_not_hang_the_import_on_windows() {
    let mut cmd = Command::new("cmd");
    // `start /b` leaves ping running with cmd's stdout after cmd exits.
    cmd.args(["/c", "start /b ping -n 60 127.0.0.1"]);
    let started = Instant::now();
    let err = run_with_timeout(cmd, Duration::from_millis(1500)).unwrap_err();
    assert!(err.contains("did not finish"), "{err}");
    assert!(
        started.elapsed() < Duration::from_secs(15),
        "returned after {:?}, not the 60 s hold",
        started.elapsed()
    );
}

/// Whether `pid` is still alive (a zombie counts as gone once reaped).
#[cfg(unix)]
fn alive(pid: i32) -> bool {
    // SAFETY: signal 0 only checks for existence.
    unsafe { libc::kill(pid, 0) == 0 }
}

/// Kills the pid in `pidfile` (if written) on drop, so a failed assertion
/// never leaves the background child behind.
#[cfg(unix)]
struct KillOnDrop<'a>(&'a std::path::Path);

#[cfg(unix)]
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
#[cfg(unix)]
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

#[cfg(unix)]
#[test]
fn login_shell_output_is_capped() {
    let mut big = Command::new("/bin/sh");
    big.args(["-c", "head -c 3000000 /dev/zero"]);
    let started = Instant::now();
    let err = run_with_timeout(big, Duration::from_secs(5)).unwrap_err();
    assert!(err.contains("more than 1024 KiB"), "{err}");
    assert!(started.elapsed() < Duration::from_secs(5));
}

#[cfg(unix)]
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
        prepare(
            req,
            &|k: &str| r.lookup().value(k),
            &r.custom(),
            false,
            &Default::default(),
        )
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
        known_keys().len(),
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

fn catalog_names() -> BTreeSet<String> {
    known_keys().into_keys().collect()
}

fn settings_in(dir: &std::path::Path) -> SettingsStore {
    SettingsStore::open(crate::settings_store::settings_file(dir))
}

fn listed(o: &ProviderKeys) -> Vec<String> {
    o.rows.iter().map(|r| r.key.clone()).collect()
}

#[test]
fn common_keys_are_catalog_keys() {
    let known = known_keys();
    for k in COMMON_KEYS {
        assert!(known.contains_key(*k), "{k} is not a catalog key");
    }
    assert_eq!(COMMON_KEYS.len(), 16);
}

#[test]
fn overview_lists_common_keys_valued_keys_and_added_keys_only() {
    let r = resolver(&[]);
    assert!(known_keys().contains_key("BAKERYHUB_API_KEY"));
    let o = overview(&r, false);
    let mut common: Vec<String> = COMMON_KEYS.iter().map(|k| k.to_string()).collect();
    common.sort();
    assert_eq!(listed(&o), common, "only the common keys by default");
    assert!(o.rows.iter().all(|r| !r.added));
    // The whole catalog is offered for Add key, names only.
    assert_eq!(o.catalog.len(), known_keys().len());
    assert!(o.catalog.iter().any(|c| c.key == "BAKERYHUB_API_KEY"));
    assert_eq!(o.agents.len(), nanosb_commands::SUPPORTED_AGENTS.len());

    // A long-tail key shows once it has a value from any source.
    r.set("BAKERYHUB_API_KEY", SECRET).unwrap();
    assert!(listed(&overview(&r, false)).contains(&"BAKERYHUB_API_KEY".to_string()));
    r.remove("BAKERYHUB_API_KEY").unwrap();
    assert!(!listed(&overview(&r, false)).contains(&"BAKERYHUB_API_KEY".to_string()));
    let env = resolver(&[("BAKERYHUB_API_KEY", SECRET)]);
    assert_eq!(
        overview(&env, false)
            .rows
            .iter()
            .find(|r| r.key == "BAKERYHUB_API_KEY")
            .map(|r| r.source),
        Some(KeySource::Environment)
    );
    r.set_login_shell(
        Ok(HashMap::from([("BAKERYHUB_API_KEY".into(), SECRET.into())])),
        true,
    );
    assert!(listed(&overview(&r, false)).contains(&"BAKERYHUB_API_KEY".to_string()));

    // An added key is listed without a value, marked added.
    r.set_custom(vec![CustomKey {
        name: "MY_PROXY_TOKEN".into(),
        agents: vec!["claude".into()],
        ..Default::default()
    }]);
    let o = overview(&r, false);
    let mine = o.rows.iter().find(|r| r.key == "MY_PROXY_TOKEN").unwrap();
    assert!(mine.added);
    assert_eq!(mine.used_by, vec!["claude".to_string()]);
    assert_eq!(mine.source, KeySource::Missing);
    let json = serde_json::to_string(&o).unwrap();
    assert!(!json.contains(SECRET), "a value crossed into a DTO: {json}");
}

#[test]
fn added_names_follow_the_rule_and_reserved_names_are_refused() {
    for ok in [
        "MY_KEY",
        "_X",
        "A1",
        "BAKERYHUB_API_KEY",
        "ANTHROPIC_API_KEY",
    ] {
        assert!(check_added_name(ok).is_ok(), "{ok}");
    }
    let long = format!("A{}", "B".repeat(64));
    for bad in ["", "A", "my_key", "1KEY", "MY-KEY", "MY KEY", long.as_str()] {
        assert!(
            check_added_name(bad)
                .unwrap_err()
                .contains("not a valid key name"),
            "{bad}"
        );
    }
    for reserved in [
        "PATH",
        "HOME",
        "USER",
        "SHELL",
        "TERM",
        "LANG",
        "PWD",
        "TMPDIR",
        "LD_PRELOAD",
        "DYLD_INSERT_LIBRARIES",
        "NANOSB_HOME",
        "KRUN_INIT",
    ] {
        assert!(
            check_added_name(reserved).unwrap_err().contains("reserved"),
            "{reserved}"
        );
    }
}

#[test]
fn key_add_and_key_delete_use_settings_and_the_fake_keychain() {
    let dir = tempfile::tempdir().unwrap();
    let settings = settings_in(dir.path());
    let r = resolver(&[]);

    // A custom key for chosen agents, with a value.
    add_key(
        &r,
        &settings,
        "MY_PROXY_TOKEN",
        &["codex".into(), "claude".into()],
        Some(SECRET),
    )
    .unwrap();
    let saved = settings.get().keys.custom;
    assert_eq!(saved.len(), 1);
    assert_eq!(
        saved[0].agents,
        vec!["claude".to_string(), "codex".to_string()]
    );
    assert_eq!(r.status().source("MY_PROXY_TOKEN"), KeySource::Stored);
    let file = std::fs::read_to_string(crate::settings_store::settings_file(dir.path())).unwrap();
    assert!(file.contains("MY_PROXY_TOKEN"));
    assert!(
        !file.contains(SECRET),
        "a value was written to settings.json"
    );

    // Duplicates, common keys, bad names, unknown agents and bad values are refused.
    let err = |name: &str, agents: &[String], value: Option<&str>| {
        add_key(&r, &settings, name, agents, value)
            .unwrap_err()
            .message
    };
    assert!(err("MY_PROXY_TOKEN", &[], None).contains("already in the list"));
    assert!(err("ANTHROPIC_API_KEY", &[], None).contains("already in the list"));
    assert!(err("PATH", &[], None).contains("reserved"));
    assert!(err("bad name", &[], None).contains("not a valid key name"));
    assert!(err("OTHER_KEY", &["nope".into()], None).contains("not a known agent"));
    assert!(err("OTHER_KEY", &[], Some("a\nb")).contains("single line"));
    assert!(!err("OTHER_KEY", &[], Some("a\nb")).contains("a\nb"));
    // The Value field's 32 KiB limit, in Rust too (never repeating the value).
    assert_eq!(
        err("OTHER_KEY", &[], Some(&"x".repeat(32 * 1024 + 1))),
        "Value for OTHER_KEY: The value is longer than 32 KiB"
    );
    assert_eq!(
        settings.get().keys.custom.len(),
        1,
        "a refused add changes nothing"
    );

    // A catalog key passes to the agents that accept it, whatever was chosen.
    add_key(&r, &settings, "BAKERYHUB_API_KEY", &["claude".into()], None).unwrap();
    let bakery = settings
        .get()
        .keys
        .custom
        .into_iter()
        .find(|k| k.name == "BAKERYHUB_API_KEY")
        .unwrap();
    assert_eq!(bakery.agents, known_keys()["BAKERYHUB_API_KEY"]);
    assert!(listed(&overview(&r, false)).contains(&"BAKERYHUB_API_KEY".to_string()));

    // Delete an added key: the value and the row go.
    delete_key(&r, &settings, "MY_PROXY_TOKEN").unwrap();
    assert_eq!(r.status().source("MY_PROXY_TOKEN"), KeySource::Missing);
    assert!(!r.is_known("MY_PROXY_TOKEN"));
    assert!(!listed(&overview(&r, false)).contains(&"MY_PROXY_TOKEN".to_string()));
    assert_eq!(settings.get().keys.custom.len(), 1);
    // An added row without a value still deletes.
    delete_key(&r, &settings, "BAKERYHUB_API_KEY").unwrap();
    assert!(settings.get().keys.custom.is_empty());

    // A common key: only its keychain value goes; the row stays.
    r.set("GEMINI_API_KEY", SECRET).unwrap();
    delete_key(&r, &settings, "GEMINI_API_KEY").unwrap();
    assert_eq!(r.status().source("GEMINI_API_KEY"), KeySource::Missing);
    assert!(listed(&overview(&r, false)).contains(&"GEMINI_API_KEY".to_string()));
    assert_eq!(
        delete_key(&r, &settings, "GEMINI_API_KEY")
            .unwrap_err()
            .code,
        crate::error::ApiErrorCode::NotFound
    );
    assert!(delete_key(&r, &settings, "PATH").is_err());
}

#[test]
fn added_keys_reach_only_the_chosen_agents() {
    use crate::new_agent::{agent_env, NewAgentReq};
    let r = resolver(&[]);
    r.set_custom(vec![
        CustomKey {
            name: "ONLY_CLAUDE".into(),
            agents: vec!["claude".into()],
            ..Default::default()
        },
        CustomKey {
            name: "EVERY_AGENT".into(),
            agents: vec![],
            ..Default::default()
        },
        CustomKey {
            name: "NO_VALUE".into(),
            agents: vec![],
            ..Default::default()
        },
    ]);
    r.set("ONLY_CLAUDE", "for-claude").unwrap();
    r.set("EVERY_AGENT", "for-all").unwrap();
    let env_for = |agent: &str| {
        let req = NewAgentReq {
            agent: agent.into(),
            ..Default::default()
        };
        let lookup = r.lookup();
        agent_env(
            &req,
            &|k: &str| lookup.value(k),
            &r.custom(),
            &Default::default(),
        )
        .unwrap()
    };
    let claude = env_for("claude");
    assert_eq!(
        claude.get("ONLY_CLAUDE").map(String::as_str),
        Some("for-claude")
    );
    assert_eq!(
        claude.get("EVERY_AGENT").map(String::as_str),
        Some("for-all")
    );
    assert!(!claude.contains_key("NO_VALUE"));
    let codex = env_for("codex");
    assert!(!codex.contains_key("ONLY_CLAUDE"));
    assert_eq!(
        codex.get("EVERY_AGENT").map(String::as_str),
        Some("for-all")
    );
}

#[test]
fn login_shell_import_includes_added_names() {
    let r = resolver(&[]);
    r.set_custom(vec![CustomKey {
        name: "MY_PROXY_TOKEN".into(),
        ..Default::default()
    }]);
    let shell = FakeShell(Ok(with_marker(b"MY_PROXY_TOKEN=t\0OTHER=x\0")));
    let vars = import_login_shell(&shell, LOGIN_SHELL_TIMEOUT, &r.names()).unwrap();
    assert_eq!(vars, HashMap::from([("MY_PROXY_TOKEN".into(), "t".into())]));
}

#[test]
fn key_add_refuses_a_catalog_key_listed_for_its_value() {
    let dir = tempfile::tempdir().unwrap();
    let settings = settings_in(dir.path());
    let r = resolver(&[("BAKERYHUB_API_KEY", SECRET)]);
    let err = add_key(&r, &settings, "BAKERYHUB_API_KEY", &[], None).unwrap_err();
    assert!(err.message.contains("already in the list"));
    assert!(!err.message.contains(SECRET));
    assert!(settings.get().keys.custom.is_empty());
}

#[test]
fn delete_keeps_the_value_when_settings_cannot_be_saved() {
    let dir = tempfile::tempdir().unwrap();
    let file = crate::settings_store::settings_file(dir.path());
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(
        &file,
        r#"{"version":99,"keys":{"custom":[{"name":"MY_PROXY_TOKEN","agents":[]}]}}"#,
    )
    .unwrap();
    let settings = SettingsStore::open(file);
    let r = resolver(&[]);
    r.set_custom(settings.get().keys.custom);
    r.set("MY_PROXY_TOKEN", SECRET).unwrap();
    assert!(delete_key(&r, &settings, "MY_PROXY_TOKEN").is_err());
    assert_eq!(r.status().source("MY_PROXY_TOKEN"), KeySource::Stored);
    assert!(r.is_added("MY_PROXY_TOKEN"));
}

#[test]
fn concurrent_adds_lose_no_entry() {
    let dir = tempfile::tempdir().unwrap();
    let settings = settings_in(dir.path());
    let r = resolver(&[]);
    std::thread::scope(|s| {
        for i in 0..8 {
            let (r, settings) = (&r, &settings);
            s.spawn(move || add_key(r, settings, &format!("MY_KEY_{i}"), &[], None).unwrap());
        }
    });
    let mut names: Vec<String> = settings
        .get()
        .keys
        .custom
        .into_iter()
        .map(|k| k.name)
        .collect();
    names.sort();
    assert_eq!(
        names,
        (0..8).map(|i| format!("MY_KEY_{i}")).collect::<Vec<_>>()
    );
    // Two adds of one name: exactly one wins.
    let results: Vec<bool> = std::thread::scope(|s| {
        let hs: Vec<_> = (0..2)
            .map(|_| s.spawn(|| add_key(&r, &settings, "SAME_KEY", &[], None).is_ok()))
            .collect();
        hs.into_iter().map(|h| h.join().unwrap()).collect()
    });
    assert_eq!(results.iter().filter(|ok| **ok).count(), 1);
}
