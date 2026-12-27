use super::*;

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
    let found = find(&ran.dir, None, &host);
    // The file's value of C was not the sandbox's, and the host's is not either.
    assert_eq!(found.unsure, names(&["C"]));
    assert_eq!(found.missing, names(&[]));
    assert_eq!(found.env, map(&[("A", "file"), ("B", "b2"), ("D", "d")]));
    let found = find(&ran.dir, Some(&map(&[("C", "now")])), &host);
    assert_eq!(found.lacks(), None);
    assert_eq!(found.env["C"], "now");

    // Neither the host nor the file has them any more.
    std::fs::write(&file, "B=file\n").unwrap();
    let found = find(&ran.dir, None, &|n| (n == "A").then(|| "x".into()));
    assert_eq!(found.missing, names(&["A", "B", "C", "D"]));
    std::fs::remove_file(&file).unwrap();
    let why = find(&ran.dir, None, &host).lacks().unwrap();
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
    let found = find(&ran.dir, None, &|n| host.get(n).cloned());
    assert_eq!((found.lacks(), &found.env), (None, &env));
    host.insert("KEY".into(), "of another program".into());
    host.remove("OTHER");
    let found = find(&ran.dir, None, &|n| host.get(n).cloned());
    assert_eq!(found.unsure, names(&["KEY"]));
    assert_eq!(found.missing, names(&["OTHER"]));
    assert!(found.env.is_empty());
    assert!(!format!("{found:?} {:?}", found.lacks()).contains("of another program"));
    // A run without them, which was asked for, does not make it the whole.
    let without = self::ran(&origin(&ran.dir), &map(&[]));
    let found = find(&without.dir, None, &|_| None);
    assert_eq!(found.missing, names(&["KEY", "OTHER"]));
    // A fork has no last run of its own: that of its source counts.
    forked(&ran.dir, "source").unwrap();
    std::fs::remove_file(ran.dir.join("state.json")).unwrap();
    let found = find(&ran.dir, None, &|n| env.get(n).cloned());
    assert_eq!((found.lacks(), &found.env), (None, &env));
    assert_eq!(origin(&ran.dir).forked_from.as_deref(), Some("source"));
    std::fs::remove_file(ran.dir.join("env.salt")).unwrap();
    let found = find(&ran.dir, None, &|n| env.get(n).cloned());
    assert_eq!(found.unsure, names(&["KEY", "OTHER"]));
}

/// Earlier versions saved no names for a sandbox of the TUI, the desktop app or an
/// SDK. Whether it had an environment is known by the digest of its last run.
#[test]
fn an_environment_whose_names_were_not_saved_is_not_taken_for_none() {
    let old = Origin {
        source: "cli".into(),
        ..Origin::default()
    };
    let none = |_: &str| None;
    let had = ran(&old, &map(&[("KEY", "secret")]));
    assert!(find(&had.dir, None, &none).lacks().is_some());
    assert_eq!(find(&had.dir, Some(&map(&[])), &none).lacks(), None);
    let had_none = ran(&old, &map(&[]));
    assert_eq!(find(&had_none.dir, None, &none).lacks(), None);
    // Nothing is known: before the digest, or no records at all.
    std::fs::remove_file(had_none.dir.join("env.salt")).unwrap();
    assert!(find(&had_none.dir, None, &none).unnamed);
    // One that says that it has none.
    let new = ran(&Origin::given("{}"), &map(&[]));
    std::fs::remove_file(new.dir.join("state.json")).unwrap();
    assert_eq!(find(&new.dir, None, &none).lacks(), None);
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
    let found = find(&ran.dir, None, &host);
    assert_eq!(found.lacks(), None, "{found:?}");
    let all = [
        ("HOSTED", "xhi"),
        ("FILED", "f"),
        ("PLAIN", "p"),
        ("TMPDIR", "/t"),
    ];
    assert_eq!(found.env, map(&all));

    // Only what is not there is missing, and it says why.
    let found = find(&ran.dir, None, &|n| (n == "HOSTED").then(|| "no".into()));
    assert_eq!(found.missing, names(&["HOSTED"]));
    assert!(found.lacks().unwrap().contains("NSB_T_HOST"));
    std::fs::remove_file(ran.tmp.path().join("my.env")).unwrap();
    let found = find(&ran.dir, None, &host);
    assert_eq!(found.missing, names(&["HOSTED", "FILED"]));

    // The file is gone, or an earlier version saved half of its path.
    for path in [
        yml.with_file_name("no.yml").to_str().unwrap(),
        "sandbox.yml",
    ] {
        origin(path);
        let found = find(&ran.dir, None, &host);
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
