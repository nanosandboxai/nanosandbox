use super::*;
use crate::new_agent::{prepare, EnvLayers, NewAgentReq};
use crate::settings_store::SettingsStore;
use crate::skill_store::{self, SkillInput};

fn settings_in(home: &Path) -> SettingsStore {
    SettingsStore::open(crate::settings_store::settings_file(home))
}

fn add(settings: &SettingsStore, home: &Path, name: &str, default: bool) -> SkillEntry {
    skill_store::save(
        settings,
        home,
        SkillInput {
            id: None,
            name: name.into(),
            description: format!("{name} skill"),
            when_to_use: String::new(),
            allowed_tools: Vec::new(),
            paths: Vec::new(),
            body: format!("# {name}\n\nDo {name}.\n"),
            default,
        },
    )
    .unwrap()
}

fn file(path: &str) -> ConfigFile {
    ConfigFile {
        relative_path: path.into(),
        content: b"x".to_vec(),
    }
}

fn picks(picked: &[&str], excluded: &[&str]) -> EntryPicks {
    EntryPicks {
        picked: picked.iter().map(|s| s.to_string()).collect(),
        excluded: excluded.iter().map(|s| s.to_string()).collect(),
    }
}

/// An interactive `agent` request prepared as the app does, with a key
/// for every provider it could ask for.
fn prepared_config(agent: &str, name: &str, skills: EntryPicks) -> sandbox::AgentSandboxConfig {
    let req = NewAgentReq {
        agent: agent.into(),
        name: Some(name.into()),
        skills,
        ..NewAgentReq::default()
    };
    let host = |_: &str| Some("sk-test".to_string());
    prepare(&req, &host, &[], false, &EnvLayers::default())
        .unwrap()
        .config
}

/// Create `config` as far as the files go: the deploy plan materialized
/// into `<root>/<name>`, as `nanosb_host::agent::create_agent` does.
fn materialize(root: &Path, config: &sandbox::AgentSandboxConfig) -> PathBuf {
    let dir = root.join(&config.sandbox.name);
    let (plan, _rc) = nanosb_host::agent::deploy_plan_for(config, &dir).unwrap();
    nanosb_host::agent::materialize_plan(&dir, &plan).unwrap();
    dir
}

#[test]
fn skill_paths_drops_prompt_files() {
    let files = [
        "claude/skills/tdd/SKILL.md",
        "claude/CLAUDE.md",
        "agents/skills/tdd/SKILL.md",
        "codex/AGENTS.md",
        "opencode/skills/tdd/SKILL.md",
        "opencode/AGENTS.md",
        "gemini/skills/tdd/SKILL.md",
        "gemini/GEMINI.md",
        "crush/skills/tdd/SKILL.md",
        "crush/CRUSH.md",
        "cursor/rules/nanosb-tdd.mdc",
        "cursor/rules/nanosandbox-agent.mdc",
        "goose/.goosehints",
        "aider/CONVENTIONS.md",
        "claude/settings.json",
        "claude/skills/tdd/extra.md",
        "claude/skills/SKILL.md",
        "cursor/rules/other.mdc",
    ]
    .map(file);
    let kept: Vec<String> = skill_paths(&files)
        .into_iter()
        .map(|f| f.relative_path)
        .collect();
    assert_eq!(
        kept,
        [
            "claude/skills/tdd/SKILL.md",
            "agents/skills/tdd/SKILL.md",
            "opencode/skills/tdd/SKILL.md",
            "gemini/skills/tdd/SKILL.md",
            "crush/skills/tdd/SKILL.md",
            "cursor/rules/nanosb-tdd.mdc",
            "goose/.goosehints",
            "aider/CONVENTIONS.md",
        ]
    );
}

#[test]
fn create_with_picked_skill_writes_skill_file() {
    let home = tempfile::tempdir().unwrap();
    let home = home.path();
    let settings = settings_in(home);
    let tdd = add(&settings, home, "tdd", false);
    let review = add(&settings, home, "code-review", true);
    let _unused = add(&settings, home, "unused", false);

    let mut config = prepared_config("claude", "sb-claude", picks(&[&tdd.id], &[]));
    let entries = skill_store::list(&settings);
    let record = prepare_create(home, &entries, &picks(&[&tdd.id], &[]), &mut config).unwrap();
    let root = home.join("sandboxes");
    let dir = materialize(&root, &config);
    record_created(home, "sb-claude", record, 42).unwrap();

    // The picked skill and the default are written; the prompt file too
    // (the create writes every generated file, as before).
    let skill = std::fs::read_to_string(dir.join("state/.claude/skills/tdd/SKILL.md")).unwrap();
    assert!(skill.contains("Do tdd."), "{skill}");
    assert!(dir
        .join("state/.claude/skills/code-review/SKILL.md")
        .exists());
    assert!(!dir.join("state/.claude/skills/unused").exists());
    assert!(dir.join("state/.claude/CLAUDE.md").exists());

    // The manifest lists only the skill files, relative to state/.
    let saved = load(home, "sb-claude")
        .unwrap()
        .expect("a sandbox-skills file");
    assert_eq!(saved.version, 1);
    assert_eq!(saved.picks, picks(&[&tdd.id], &[]));
    assert_eq!(
        saved.written,
        [
            ".claude/skills/code-review/SKILL.md",
            ".claude/skills/tdd/SKILL.md"
        ]
    );
    assert_eq!(
        saved.applied_hashes,
        BTreeMap::from([
            (tdd.id.clone(), tdd.content_hash.clone()),
            (review.id.clone(), review.content_hash.clone()),
        ])
    );
    assert!(!saved.restart_pending);
    assert_eq!(saved.applied_ms, 42);
    // Every written path exists under state/.
    for p in &saved.written {
        assert!(dir.join("state").join(p).is_file(), "{p}");
    }
}

#[test]
fn an_excluded_default_is_not_written() {
    let home = tempfile::tempdir().unwrap();
    let home = home.path();
    let settings = settings_in(home);
    let review = add(&settings, home, "code-review", true);
    let p = picks(&[], &[&review.id]);
    let mut config = prepared_config("claude", "sb-excl", p.clone());
    let record = prepare_create(home, &skill_store::list(&settings), &p, &mut config).unwrap();
    let dir = materialize(&home.join("sandboxes"), &config);
    assert!(record.written.is_empty());
    assert!(record.applied_hashes.is_empty());
    assert!(!dir.join("state/.claude/skills").exists());
    // No skills: the agent config is left for the plan to build, as before.
    assert!(config.resolved_agent.is_none());
}

#[test]
fn each_agent_gets_its_own_skill_files() {
    let home = tempfile::tempdir().unwrap();
    let home = home.path();
    let settings = settings_in(home);
    let tdd = add(&settings, home, "tdd", false);
    let p = picks(&[&tdd.id], &[]);
    for (agent, want) in [
        ("codex", ".agents/skills/tdd/SKILL.md"),
        ("cursor", ".cursor/rules/nanosb-tdd.mdc"),
        ("goose", ".config_goose/.goosehints"),
        ("aider", ".aider/CONVENTIONS.md"),
        ("gemini", ".gemini/skills/tdd/SKILL.md"),
    ] {
        let name = format!("sb-{agent}");
        let mut config = prepared_config(agent, &name, p.clone());
        let record = prepare_create(home, &skill_store::list(&settings), &p, &mut config).unwrap();
        let dir = materialize(&home.join("sandboxes"), &config);
        assert_eq!(record.written, [want], "{agent}");
        let text = std::fs::read_to_string(dir.join("state").join(want)).unwrap();
        assert!(text.contains("Do tdd."), "{agent}: {text}");
    }
}

#[test]
fn create_needs_no_network() {
    // Every catalog points at an address nothing answers on: a create that
    // fetched anything would fail.
    for var in [
        "NANOSB_SKILLS_PUBLIC_CATALOG_URL",
        "NANOSB_SKILLS_LOCAL_CATALOG_URL",
        "NANOSB_LOCAL_SKILLS_RAW_BASE_URL",
    ] {
        std::env::set_var(var, "http://127.0.0.1:9/unreachable");
    }
    std::env::set_var("NANOSB_SKILLS_HTTP_TIMEOUT_SECS", "1");
    let home = tempfile::tempdir().unwrap();
    let home = home.path();
    let settings = settings_in(home);
    let tdd = add(&settings, home, "tdd", false);
    let p = picks(&[&tdd.id], &[]);
    let mut config = prepared_config("claude", "sb-offline", p.clone());
    let record = prepare_create(home, &skill_store::list(&settings), &p, &mut config).unwrap();
    let dir = materialize(&home.join("sandboxes"), &config);
    record_created(home, "sb-offline", record, 1).unwrap();
    assert!(dir.join("state/.claude/skills/tdd/SKILL.md").is_file());
}

#[test]
fn an_unreadable_store_skill_fails_the_create_naming_it() {
    let home = tempfile::tempdir().unwrap();
    let home = home.path();
    let settings = settings_in(home);
    let tdd = add(&settings, home, "tdd", false);
    std::fs::remove_file(skill_store::skill_file(home, &tdd.id)).unwrap();
    let p = picks(&[&tdd.id], &[]);
    let mut config = prepared_config("claude", "sb-broken", p.clone());
    let err = prepare_create(home, &skill_store::list(&settings), &p, &mut config).unwrap_err();
    assert_eq!(err.code, crate::error::ApiErrorCode::Conflict);
    assert!(
        err.message.starts_with("Skill tdd can't be read"),
        "{}",
        err.message
    );
    assert!(config.resolved_agent.is_none());
    assert!(load(home, "sb-broken").unwrap().is_none());
}

#[test]
fn agents_without_skill_files_still_create_and_record_the_picks() {
    let home = tempfile::tempdir().unwrap();
    let home = home.path();
    let settings = settings_in(home);
    let tdd = add(&settings, home, "tdd", false);
    let p = picks(&[&tdd.id], &[]);
    for agent in ["oh-my-openagent", "oh-my-codex", "oh-my-claude"] {
        let name = format!("sb-{agent}");
        let mut config = prepared_config(agent, &name, p.clone());
        let record = prepare_create(home, &skill_store::list(&settings), &p, &mut config).unwrap();
        materialize(&home.join("sandboxes"), &config);
        record_created(home, &name, record, 7).unwrap();
        let saved = load(home, &name).unwrap().unwrap();
        assert_eq!(saved.picks, p, "{agent}");
        assert!(saved.written.is_empty(), "{agent}");
    }
}

#[test]
fn save_load_and_forget() {
    let home = tempfile::tempdir().unwrap();
    let home = home.path();
    assert!(load(home, "sb").unwrap().is_none());
    let record = SandboxSkills {
        picks: picks(&["a1"], &["b2"]),
        written: vec![".claude/skills/x/SKILL.md".into()],
        applied_hashes: BTreeMap::from([("a1".into(), "h".into())]),
        restart_pending: true,
        applied_ms: 9,
        ..SandboxSkills::default()
    };
    save(home, "sb", &record).unwrap();
    assert_eq!(
        path(home, "sb").unwrap(),
        home.join("desktop/sandbox-skills/sb.json")
    );
    assert_eq!(load(home, "sb").unwrap(), Some(record));
    // No temp file is left beside it.
    let names: Vec<String> = std::fs::read_dir(dir(home))
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(names, ["sb.json"]);
    assert_eq!(sandboxes(home), ["sb"]);
    forget(home, "sb").unwrap();
    forget(home, "sb").unwrap();
    assert!(load(home, "sb").unwrap().is_none());
    // A name that is not a plain file name is refused.
    assert!(path(home, "../x").is_err());
    assert!(save(home, "a/b", &SandboxSkills::default()).is_err());
    // A damaged file is an error, not "no file".
    std::fs::write(path(home, "bad").unwrap(), "{").unwrap();
    assert!(load(home, "bad").is_err());
}

#[test]
fn dropping_a_skill_updates_every_sandbox_that_names_it() {
    let home = tempfile::tempdir().unwrap();
    let home = home.path();
    let with = |p: EntryPicks| SandboxSkills {
        picks: p,
        written: vec![".claude/skills/gone/SKILL.md".into()],
        ..SandboxSkills::default()
    };
    save(home, "picks-it", &with(picks(&["gone", "kept"], &[]))).unwrap();
    save(home, "excludes-it", &with(picks(&[], &["gone"]))).unwrap();
    save(home, "other", &with(picks(&["kept"], &[]))).unwrap();
    assert_eq!(
        drop_skill(home, "gone").unwrap(),
        ["excludes-it", "picks-it"]
    );
    assert_eq!(
        load(home, "picks-it").unwrap().unwrap().picks,
        picks(&["kept"], &[])
    );
    let excl = load(home, "excludes-it").unwrap().unwrap();
    assert_eq!(excl.picks, EntryPicks::default());
    // Its files in state/ are Apply's to remove: the manifest keeps them.
    assert_eq!(excl.written, [".claude/skills/gone/SKILL.md"]);
    assert_eq!(
        load(home, "other").unwrap().unwrap(),
        with(picks(&["kept"], &[]))
    );
    assert!(drop_skill(home, "gone").unwrap().is_empty());
}

#[test]
fn usage_counts_picks_and_defaults_not_excluded() {
    let home = tempfile::tempdir().unwrap();
    let home = home.path();
    let picked = SkillEntry {
        id: "p1".into(),
        name: "tdd".into(),
        ..SkillEntry::default()
    };
    let default = SkillEntry {
        id: "d1".into(),
        name: "review".into(),
        default: true,
        ..SkillEntry::default()
    };
    let entries = [picked, default];
    let rec = |p: EntryPicks| SandboxSkills {
        picks: p,
        ..SandboxSkills::default()
    };
    save(home, "a", &rec(picks(&["p1"], &[]))).unwrap();
    save(home, "b", &rec(picks(&[], &["d1"]))).unwrap();
    save(home, "c", &rec(EntryPicks::default())).unwrap();
    assert_eq!(usage(home, &entries, "p1"), ["a"]);
    assert_eq!(usage(home, &entries, "d1"), ["a", "c"]);
    assert!(usage(home, &entries, "nope").is_empty());
}

/// The runtime's per-file limit for an agent config file
/// (`sandbox::deploy::mount_planner::MAX_AGENT_CONFIG_FILE_BYTES`, not
/// exported).
const MAX_AGENT_CONFIG_FILE_BYTES: usize = 256 * 1024;

/// The largest SKILL.md the store keeps, delivered as each agent's skill
/// file, stays within the runtime's per-file limit.
#[test]
fn the_largest_skill_fits_every_agent_file() {
    let home = tempfile::tempdir().unwrap();
    let home = home.path();
    let settings = settings_in(home);
    // A long description and paths make the per-agent wrapping largest.
    let input = |body: String| SkillInput {
        id: None,
        name: "a".repeat(64),
        description: "d".repeat(1024),
        when_to_use: String::new(),
        allowed_tools: Vec::new(),
        paths: vec!["src/**/*.rs".into(), "tests/**".into()],
        body,
        default: false,
    };
    let probe = skill_store::rendered_text(&skill_def(&input(String::new()))).unwrap();
    let body = "x".repeat(skill_store::SKILL_FILE_MAX - probe.len() - 1);
    let entry = skill_store::save(&settings, home, input(body)).unwrap();
    let stored = std::fs::metadata(skill_store::skill_file(home, &entry.id))
        .unwrap()
        .len() as usize;
    assert_eq!(
        stored,
        skill_store::SKILL_FILE_MAX,
        "the probe misses the limit"
    );
    let def = skill_store::content(home, &entry.id).unwrap();
    for agent in [
        sandbox::AgentType::Claude,
        sandbox::AgentType::Codex,
        sandbox::AgentType::Cursor,
        sandbox::AgentType::Opencode,
        sandbox::AgentType::Gemini,
        sandbox::AgentType::Crush,
    ] {
        let files = sandbox::deploy::SkillsGenerator::generate_all(
            std::slice::from_ref(&def),
            &agent,
            "default",
            "",
        );
        for f in skill_paths(&files) {
            assert!(
                f.content.len() <= MAX_AGENT_CONFIG_FILE_BYTES,
                "{agent:?} {}: {} bytes",
                f.relative_path,
                f.content.len()
            );
        }
    }
}

fn skill_def(input: &SkillInput) -> SkillDef {
    SkillDef {
        name: input.name.clone(),
        description: input.description.clone(),
        content: input.body.clone(),
        version: String::new(),
        tags: Vec::new(),
        when_to_use: input.when_to_use.clone(),
        allowed_tools: input.allowed_tools.clone(),
        user_invocable: None,
        paths: input.paths.clone(),
    }
}
