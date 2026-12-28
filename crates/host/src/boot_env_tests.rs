use super::*;

/// The user's shell has these variables.
fn shell(get: &dyn Fn(&str) -> Option<String>) -> Host<'_> {
    Host::of_user(get)
}

fn map(vars: &[(&str, &str)]) -> HashMap<String, String> {
    vars.iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect()
}

fn names(names: &[&str]) -> BTreeSet<String> {
    names.iter().map(|n| n.to_string()).collect()
}

/// A sandbox that ran with `env`, started as `origin` says.
struct Ran {
    tmp: tempfile::TempDir,
    dir: std::path::PathBuf,
}

fn ran(origin: &Origin, env: &HashMap<String, String>) -> Ran {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("web");
    crate::apply::ensure_env_salt(&dir).unwrap();
    let salt = crate::apply::read_env_salt(&dir);
    let state = serde_json::json!({
        "sandbox_name": "web", "state": "stopped", "pid": null, "exit_code": 0, "started_at": "t",
        "config_hash": crate::apply::recorded_hash("{}", env, salt.as_ref()),
    });
    std::fs::write(dir.join("state.json"), state.to_string()).unwrap();
    std::fs::write(dir.join("origin.json"), origin.to_json()).unwrap();
    Ran { tmp, dir }
}

fn flags(args: &[&str]) -> Vec<String> {
    args.iter().map(|a| a.to_string()).collect()
}

#[test]
fn the_flags_of_run_are_looked_up_again() {
    let tmp = tempfile::tempdir().unwrap();
    let file = tmp.path().join("env");
    std::fs::write(&file, "A=file\nB=file\nC=file\n").unwrap();
    let file = file.to_str().unwrap().to_string();
    let origin = Origin::cli(flags(&["A", "B", "C"]), vec![file.clone()]).with_flags(&flags(&[
        "B",
        "C=by hand",
        "D",
    ]));
    let ran = ran(
        &origin,
        &map(&[("A", "file"), ("B", "b"), ("C", "by hand"), ("D", "d")]),
    );
    let host = map(&[("A", "x"), ("B", "b2"), ("C", "x"), ("D", "d")]);
    let host = |n: &str| host.get(n).cloned();
    let found = find(&ran.dir, None, shell(&host));
    // The file's value of C was not the sandbox's, and the host's is not either.
    assert_eq!(found.unsure, names(&["C"]));
    assert_eq!(found.missing, names(&[]));
    assert_eq!(found.env, map(&[("A", "file"), ("B", "b2"), ("D", "d")]));
    let found = find(&ran.dir, Some(&map(&[("C", "now")])), shell(&host));
    assert_eq!(found.lacks(), None);
    assert_eq!(found.env["C"], "now");

    // Neither the host nor the file has them any more.
    std::fs::write(&file, "B=file\n").unwrap();
    let found = find(&ran.dir, None, shell(&|n| (n == "A").then(|| "x".into())));
    assert_eq!(found.missing, names(&["A", "B", "C", "D"]));
    std::fs::remove_file(&file).unwrap();
    let why = find(&ran.dir, None, shell(&host)).lacks().unwrap();
    assert!(why.contains("no value for A;"), "{why}");
    assert!(why.contains(&file), "{why}");
}

/// What a program gave is taken from the host only when all of it is what the last
/// run had.
#[test]
fn a_value_of_the_same_name_is_not_taken_for_the_sandboxs() {
    let env = map(&[("KEY", "secret"), ("OTHER", "o")]);
    let ran = ran(&Origin::given(&serde_json::to_string(&env).unwrap()), &env);
    let mut host = env.clone();
    let found = find(&ran.dir, None, shell(&|n| host.get(n).cloned()));
    assert_eq!((found.lacks(), &found.env), (None, &env));
    host.insert("KEY".into(), "of another program".into());
    host.remove("OTHER");
    let found = find(&ran.dir, None, shell(&|n| host.get(n).cloned()));
    assert_eq!(found.unsure, names(&["KEY"]));
    assert_eq!(found.missing, names(&["OTHER"]));
    assert!(found.env.is_empty());
    assert!(!format!("{found:?} {:?}", found.lacks()).contains("of another program"));
    // A run without them, which was asked for, does not make it the whole.
    let without = self::ran(&origin(&ran.dir), &map(&[]));
    let found = find(&without.dir, None, shell(&|_| None));
    assert_eq!(found.missing, names(&["KEY", "OTHER"]));
    // A fork has no last run of its own: that of its source counts.
    forked(&ran.dir, "source").unwrap();
    std::fs::remove_file(ran.dir.join("state.json")).unwrap();
    let found = find(&ran.dir, None, shell(&|n| env.get(n).cloned()));
    assert_eq!((found.lacks(), &found.env), (None, &env));
    assert_eq!(origin(&ran.dir).forked_from.as_deref(), Some("source"));
    std::fs::remove_file(ran.dir.join("env.salt")).unwrap();
    let found = find(&ran.dir, None, shell(&|n| env.get(n).cloned()));
    assert_eq!(found.unsure, names(&["KEY", "OTHER"]));
}

/// Earlier versions saved no names for a sandbox of the TUI, the desktop app or an
/// SDK. It starts, and its user is told, unless the digest of its last run says that
/// it had none.
#[test]
fn a_sandbox_of_an_earlier_version_starts_and_says_what_nobody_knows() {
    let old = Origin {
        source: "cli".into(),
        ..Origin::default()
    };
    let none = |_: &str| None;
    let look = |dir: &Path, given: Option<&[(&str, &str)]>| {
        let given = given.map(map);
        let given = given.as_ref();
        let found = find(dir, given, shell(&none));
        assert_eq!(found.lacks(), None);
        found.unnamed
    };
    let had = ran(&old, &map(&[("KEY", "secret")]));
    assert!(look(&had.dir, None));
    assert!(!look(&had.dir, Some(&[])));
    let had_none = ran(&old, &map(&[]));
    assert!(!look(&had_none.dir, None));
    // Until somebody says so, also after a start without.
    let asked = Origin {
        env_unknown: true,
        ..old.clone()
    };
    let started = ran(&asked, &map(&[]));
    assert!(look(&started.dir, None));
    let notice = unknown_notice(&started.dir).unwrap();
    assert!(
        notice.contains("nanosb restart -e NAME=VALUE web"),
        "{notice}"
    );
    assert_eq!(unknown_notice(&had.dir), None);
    // Nothing is known: before the digest, or no records at all.
    std::fs::remove_file(had_none.dir.join("env.salt")).unwrap();
    assert!(look(&had_none.dir, None));
    std::fs::remove_file(had_none.dir.join("origin.json")).unwrap();
    assert!(look(&had_none.dir, None));
    // `nanosb apply` always recorded them, and so does this version.
    for known in [Origin::manifest(None, vec![]), Origin::given("{}")] {
        let known = Origin {
            names_env: known.source == "cli",
            ..known
        };
        let known = ran(&known, &map(&[]));
        std::fs::remove_file(known.dir.join("state.json")).unwrap();
        assert!(!look(&known.dir, None));
    }
}

/// Names that an earlier version recorded are asked for. What the agent's plan set is
/// among them, and is known; a file without its folder could be another one now.
#[test]
fn a_record_of_an_earlier_version_is_kept_to() {
    let old = Origin {
        source: "cli".into(),
        env_keys: flags(&["KEY", "FILED", "TMPDIR", "CLAUDE_CONFIG_DIR"]),
        env_files: flags(&["Cargo.toml"]),
        ..Origin::default()
    };
    let ran = ran(&old, &map(&[]));
    let found = find(&ran.dir, None, shell(&|_| None));
    assert_eq!(found.missing, names(&["KEY", "FILED"]));
    assert!(found.lacks().unwrap().contains("`Cargo.toml`"));
    assert_eq!(found.env["CLAUDE_CONFIG_DIR"], "/home/developer/.claude");
}

/// The helper, or an app, may have another shell's value: it counts only if it is
/// the one of the last run.
#[test]
fn a_value_of_another_process_is_used_only_if_it_is_the_last_runs() {
    let tmp = tempfile::tempdir().unwrap();
    let yml = tmp.path().join("sandbox.yml");
    let text = "sandboxes: { web: { image: alpine, env: { KEY: '${KEY}', PLAIN: p } } }";
    std::fs::write(&yml, text).unwrap();
    let env = map(&[("KEY", "mine"), ("PLAIN", "p")]);
    let names_of = || flags(&["KEY", "PLAIN"]);
    let file = tmp.path().join("env");
    std::fs::write(&file, "PLAIN=p\n").unwrap();
    let file = file.to_str().unwrap().to_string();
    for origin in [
        Origin::cli(names_of(), vec![file]).with_flags(&flags(&["KEY"])),
        Origin::manifest(Some(yml.to_str().unwrap().into()), names_of()),
    ] {
        let ran = ran(&origin, &env);
        for (value, used) in [("mine", true), ("of another project", false)] {
            let get = |n: &str| (n == "KEY").then(|| value.to_string());
            let found = find(&ran.dir, None, Host::of_other(&get));
            assert_eq!(found.lacks().is_none(), used, "{origin:?} {value}");
            assert_eq!(found.unsure.contains("KEY"), !used);
            assert_eq!(found.env.contains_key("KEY"), used);
            if !used {
                assert_eq!(
                    found.lacks().unwrap(),
                    "the value of KEY may have changed since its last run"
                );
                // The shell's own value is used.
                assert_eq!(found.restart_command("web", &origin), "nanosb restart web");
            }
            assert_eq!(found.env["PLAIN"], "p");
            // The user's own shell is asked for what it has now.
            let found = find(&ran.dir, None, shell(&get));
            assert_eq!((found.lacks(), &*found.env["KEY"]), (None, value));
        }
    }
}

/// A registry login is one thing for the user, and not a variable of theirs.
#[test]
fn a_registry_login_is_asked_for_by_what_it_is() {
    let env = map(&[
        ("MINE", "m"),
        ("NANOSB_DOCKER_AUTH", "[]"),
        ("DOCKER_CONFIG", "/run/nanosb/docker"),
    ]);
    let ran = ran(&Origin::given(&serde_json::to_string(&env).unwrap()), &env);
    let none = |_: &str| None;
    let mine = map(&[("MINE", "m")]);
    let found = find(&ran.dir, Some(&mine), shell(&none));
    assert_eq!(
        found.lacks().unwrap(),
        "no value for the registry login (NANOSB_DOCKER_AUTH)"
    );
    let both = map(&[("MINE", "m"), ("NANOSB_DOCKER_AUTH", "[]")]);
    let found = find(&ran.dir, Some(&both), shell(&none));
    assert_eq!((found.lacks(), found.env), (None, env));
    // One of the user's own is asked for.
    let own = Origin::given(r#"{"DOCKER_CONFIG":"/mine"}"#);
    assert_eq!(own.env_keys, ["DOCKER_CONFIG"]);
}

/// What a restart is given with flags is looked for there from then on; what a
/// program gives does not change where a name came from.
#[test]
fn a_restart_changes_where_a_value_comes_from() {
    let first =
        Origin::cli(flags(&["A", "B", "C"]), vec!["/f".into()]).with_flags(&flags(&["A", "B=b"]));
    let given = map(&[("A", "1"), ("B", "2"), ("C", "3"), ("D", "4")]);
    let mut origin = first.clone();
    origin.now_from(&given, Some((&flags(&["A=1", "B"]), &flags(&["/g"]))));
    assert_eq!(origin.env_keys, ["A", "B", "C", "D"]);
    assert_eq!(
        (origin.host_keys, origin.given_keys),
        (flags(&["B"]), flags(&["A"]))
    );
    assert_eq!(origin.env_files, ["/f", "/g"]);
    let mut origin = first.clone();
    origin.now_from(&given, None);
    assert_eq!(origin.host_keys, first.host_keys);
    assert_eq!(origin.given_keys, ["B", "D"]);
}

/// The desktop starts a sandbox with what it finds in the env file on record, a new
/// variable of it too. That one stays the file's: the next start finds it there.
#[test]
fn what_a_program_took_from_the_env_file_stays_the_files() {
    let tmp = tempfile::tempdir().unwrap();
    let file = tmp.path().join("env");
    std::fs::write(&file, "OLD=o\n").unwrap();
    let origin = Origin::cli(flags(&["OLD"]), flags(&[file.to_str().unwrap()]));
    let ran = ran(&origin, &map(&[("OLD", "o")]));
    std::fs::write(&file, "OLD=o\nNEW=n\n").unwrap();
    let found = find(&ran.dir, None, Host::of_other(&|_| None));
    assert_eq!(found.env, map(&[("OLD", "o"), ("NEW", "n")]));

    let mut now = origin.clone();
    let mut given = found.env;
    given.insert("BYHAND".into(), "b".into());
    now.now_from(&given, None);
    assert_eq!(now.given_keys, ["BYHAND"]);
    assert_eq!(now.env_keys, ["BYHAND", "NEW", "OLD"]);
    // Another value than the file's was given by hand.
    let mut other = origin.clone();
    other.now_from(&map(&[("OLD", "o"), ("NEW", "another")]), None);
    assert_eq!(other.given_keys, ["NEW"]);

    let mut now = origin;
    now.now_from(&map(&[("OLD", "o"), ("NEW", "n")]), None);
    std::fs::write(ran.dir.join("origin.json"), now.to_json()).unwrap();
    let found = find(&ran.dir, None, shell(&|_| None));
    assert_eq!(found.lacks(), None);
    assert_eq!(found.env, map(&[("OLD", "o"), ("NEW", "n")]));
    // Gone from the file, it is missed.
    std::fs::write(&file, "OLD=o\n").unwrap();
    let found = find(&ran.dir, None, shell(&|_| None));
    assert_eq!(found.missing, names(&["NEW"]));
}

#[test]
fn a_command_names_a_sandbox_as_one_word() {
    let found = Found::default();
    let command = |name| found.restart_command(name, &Origin::default());
    assert_eq!(command("web-1.a_b"), "nanosb restart web-1.a_b");
    let boxed = match cfg!(windows) {
        true => r#"nanosb restart "my box""#,
        false => "nanosb restart 'my box'",
    };
    assert_eq!(command("my box"), boxed);
    #[cfg(unix)]
    assert_eq!(command("a'b"), r"nanosb restart 'a'\''b'");
    // Nor is a variable's name, which a sandbox.yml can choose, more than one.
    let found = Found {
        missing: names(&["A;b"]),
        ..Found::default()
    };
    let odd = match cfg!(windows) {
        true => r#"nanosb restart -e "A;b=VALUE" web"#,
        false => "nanosb restart -e 'A;b=VALUE' web",
    };
    assert_eq!(found.restart_command("web", &Origin::default()), odd);
}

#[test]
fn a_sandbox_yml_is_read_again() {
    let mut origin = Origin::manifest(None, flags(&["HOSTED", "FILED", "PLAIN", "TMPDIR"]));
    origin.own_env.insert("TMPDIR".into(), "/t".into());
    let ran = ran(&origin, &map(&[]));
    let yml = ran.tmp.path().join("sandbox.yml");
    let text = r#"
sandboxes:
  other:
    image: alpine
    env: { BAD: "${NOT_SET_FOR_OTHER}" }
  key:
    name: web
    image: alpine
    env_file: my.env
    env: { HOSTED: "x${NSB_T_HOST}${INNER}", PLAIN: p, NEW: later }
"#;
    std::fs::write(&yml, text).unwrap();
    std::fs::write(ran.tmp.path().join("my.env"), "FILED=f\nINNER=i\n").unwrap();
    let origin = |path: &str| {
        let origin = Origin {
            manifest_path: Some(path.to_string()),
            ..origin.clone()
        };
        std::fs::write(ran.dir.join("origin.json"), origin.to_json()).unwrap();
    };
    origin(yml.to_str().unwrap());
    let host = |n: &str| (n == "NSB_T_HOST").then(|| "h".to_string());
    let found = find(&ran.dir, None, shell(&host));
    assert_eq!(found.lacks(), None, "{found:?}");
    let all = [
        ("HOSTED", "xhi"),
        ("FILED", "f"),
        ("PLAIN", "p"),
        ("TMPDIR", "/t"),
    ];
    assert_eq!(found.env, map(&all));

    // Only what is not there is missing, and it says why.
    let found = find(
        &ran.dir,
        None,
        shell(&|n| (n == "HOSTED").then(|| "no".into())),
    );
    assert_eq!(found.missing, names(&["HOSTED"]));
    assert!(found.lacks().unwrap().contains("NSB_T_HOST"));
    std::fs::remove_file(ran.tmp.path().join("my.env")).unwrap();
    let found = find(&ran.dir, None, shell(&host));
    assert_eq!(found.missing, names(&["HOSTED", "FILED"]));

    // The file is gone, or an earlier version saved half of its path.
    for path in [
        yml.with_file_name("no.yml").to_str().unwrap(),
        "sandbox.yml",
    ] {
        origin(path);
        let found = find(&ran.dir, None, shell(&host));
        assert_eq!(found.missing, names(&["HOSTED", "FILED", "PLAIN"]));
        assert!(found.lacks().unwrap().contains(path), "{found:?}");
    }
}

/// An agent's own settings are in its record, the user's values are not.
#[test]
fn only_what_the_plan_sets_itself_is_saved() {
    let mut config = sandbox::AgentSandboxConfig::default();
    config.sandbox.name = "g".into();
    config.sandbox.image = "goose".into();
    config.agent_type = Some(sandbox::AgentType::Goose);
    config.model = Some("anthropic/claude-x".into());
    config.sandbox.env = map(&[
        ("ANTHROPIC_API_KEY", "secret"),
        ("GOOSE_PROVIDER", "anthropic"),
        ("GOOSE_MODEL", "mine"),
    ]);
    let tmp = tempfile::tempdir().unwrap();
    let (_, rc) = crate::agent::deploy_plan_for(&config, tmp.path()).unwrap();
    let own = own_env(&config, &rc.env);
    assert_eq!(own["GOOSE_PROVIDER"], "anthropic");
    assert!(own.contains_key("TMPDIR"), "{own:?}");
    assert!(!own.contains_key("GOOSE_MODEL"), "{own:?}");
    assert!(!own.values().any(|v| v == "secret"));
}

/// A value that comes from where an app looks last is told, until it is the last run's.
#[test]
fn a_value_that_moved_is_told_once() {
    let tmp = tempfile::tempdir().unwrap();
    let yml = tmp.path().join("sandbox.yml");
    let text = "sandboxes: { web: { image: alpine, env_file: .env, env: { KEY: '${K}' } } }";
    std::fs::write(&yml, text).unwrap();
    let file = tmp.path().join(".env");
    let origin = Origin::manifest(Some(yml.to_str().unwrap().into()), flags(&["KEY"]));
    let rest = |n: &str| (n == "K").then(|| "personal".to_string());
    for (last, file_has, moved) in [
        ("project", true, false),
        ("project", false, true),
        ("personal", false, false),
    ] {
        std::fs::write(&file, if file_has { "K=project\n" } else { "" }).unwrap();
        let ran = ran(&origin, &map(&[("KEY", last)]));
        let found = find(&ran.dir, None, Host::of_maker(&|_| None, &rest));
        assert_eq!(found.lacks(), None);
        assert_eq!(found.moved.contains("KEY"), moved, "{last} {file_has}");
    }
}
