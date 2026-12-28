use super::*;
use crate::new_agent::{prepare, EnvLayers, NewAgentReq};
use crate::settings_store::SettingsStore;
use crate::skill_store::{self, SkillInput};
#[cfg(unix)]
use std::os::unix::fs::FileTypeExt;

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
    nanosb_host::agent::materialize_plan(&nanosb_host::starting::claim(&dir).unwrap(), &plan)
        .unwrap();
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
    // `prepare_create` takes no registry client (nor builds one): it reads
    // the store's own files only. No process-wide env var is touched here,
    // so tests running beside it are unaffected.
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

/// The sheet's pre-Create check (`agent_check`) names an unreadable
/// picked or default skill, as Create would; a readable one is no problem.
#[test]
fn create_check_names_an_unreadable_skill() {
    let home = tempfile::tempdir().unwrap();
    let home = home.path();
    let settings = settings_in(home);
    let tdd = add(&settings, home, "tdd", false);
    let lint = add(&settings, home, "lint", true);
    let entries = skill_store::list(&settings);
    assert_eq!(check_picks(home, &entries, &picks(&[&tdd.id], &[])), None);
    std::fs::remove_file(skill_store::skill_file(home, &lint.id)).unwrap();
    let message = check_picks(home, &entries, &picks(&[&tdd.id], &[])).unwrap();
    assert!(message.starts_with("Skill lint can't be read"), "{message}");
    // Left out: no problem.
    assert_eq!(check_picks(home, &entries, &picks(&[], &[&lint.id])), None);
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
    let dropped = drop_skill(home, "gone").unwrap();
    assert_eq!(dropped.updated, ["excludes-it", "picks-it"]);
    assert!(dropped.unreadable.is_empty());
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
    assert!(drop_skill(home, "gone").unwrap().updated.is_empty());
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

// ── Apply ─────────────────────────────────────────────────────────────────

fn claude() -> Target {
    Target {
        agent_type: sandbox::AgentType::Claude,
        prompt: String::new(),
    }
}

/// A sandbox `name` of `agent` created in the app with `p`: its files
/// materialized under `<home>/sandboxes/<name>` and its record saved.
fn created(
    home: &Path,
    settings: &SettingsStore,
    agent: &str,
    name: &str,
    p: &EntryPicks,
) -> PathBuf {
    let mut config = prepared_config(agent, name, p.clone());
    let record = prepare_create(home, &skill_store::list(settings), p, &mut config).unwrap();
    let dir = materialize(&home.join("sandboxes"), &config);
    record_created(home, name, record, 10).unwrap();
    dir
}

#[test]
fn apply_removes_only_manifest_files() {
    let home = tempfile::tempdir().unwrap();
    let home = home.path();
    let settings = settings_in(home);
    let tdd = add(&settings, home, "tdd", false);
    let review = add(&settings, home, "code-review", false);
    let both = picks(&[&tdd.id, &review.id], &[]);
    let dir = created(home, &settings, "claude", "sb", &both);
    // The agent's (or the user's) own skill, never written by the app.
    let mine = dir.join("state/.claude/skills/mine/SKILL.md");
    std::fs::create_dir_all(mine.parent().unwrap()).unwrap();
    std::fs::write(&mine, "mine").unwrap();

    let only_tdd = picks(&[&tdd.id], &[]);
    let result = apply(
        home,
        &dir,
        "sb",
        &skill_store::list(&settings),
        &only_tdd,
        Some(&claude()),
        false,
        99,
    )
    .unwrap();
    assert_eq!(
        result,
        ApplyResult {
            written: 1,
            removed: 1,
            running: false
        }
    );
    assert!(dir.join("state/.claude/skills/tdd/SKILL.md").is_file());
    assert!(!dir.join("state/.claude/skills/code-review").exists());
    assert_eq!(std::fs::read_to_string(&mine).unwrap(), "mine");
    // The prompt file is not the app's to rewrite.
    assert!(dir.join("state/.claude/CLAUDE.md").is_file());
    let saved = load(home, "sb").unwrap().unwrap();
    assert_eq!(saved.picks, only_tdd);
    assert_eq!(saved.written, [".claude/skills/tdd/SKILL.md"]);
    assert_eq!(
        saved.applied_hashes,
        BTreeMap::from([(tdd.id.clone(), tdd.content_hash.clone())])
    );
    assert_eq!(saved.applied_ms, 99);
}

#[test]
fn apply_goose_rewrites_hints_without_skills() {
    let home = tempfile::tempdir().unwrap();
    let home = home.path();
    let settings = settings_in(home);
    let tdd = add(&settings, home, "tdd", false);
    for (agent, agent_type, file) in [
        (
            "goose",
            sandbox::AgentType::Goose,
            ".config_goose/.goosehints",
        ),
        ("aider", sandbox::AgentType::Aider, ".aider/CONVENTIONS.md"),
    ] {
        let name = format!("sb-{agent}");
        let dir = created(home, &settings, agent, &name, &picks(&[&tdd.id], &[]));
        let path = dir.join("state").join(file);
        assert!(std::fs::read_to_string(&path).unwrap().contains("Do tdd."));
        let target = Target {
            agent_type,
            prompt: String::new(),
        };
        let none = EntryPicks::default();
        let entries = skill_store::list(&settings);
        let result = apply(home, &dir, &name, &entries, &none, Some(&target), false, 5).unwrap();
        assert_eq!(result.removed, 0, "{agent}");
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(!text.contains("Do tdd."), "{agent}: {text}");
        assert!(text.contains("Sandbox Environment"), "{agent}: {text}");
        // Always listed for these agents, with or without skills.
        assert_eq!(load(home, &name).unwrap().unwrap().written, [file]);
    }
}

#[test]
fn create_lists_whole_files_without_skills() {
    let home = tempfile::tempdir().unwrap();
    let home = home.path();
    let settings = settings_in(home);
    let dir = created(home, &settings, "goose", "sb-g", &EntryPicks::default());
    let saved = load(home, "sb-g").unwrap().unwrap();
    assert_eq!(saved.written, [".config_goose/.goosehints"]);
    assert!(dir.join("state/.config_goose/.goosehints").is_file());
}

#[test]
fn apply_stopped_sets_no_restart_pending() {
    let home = tempfile::tempdir().unwrap();
    let home = home.path();
    let settings = settings_in(home);
    let tdd = add(&settings, home, "tdd", false);
    let dir = created(home, &settings, "claude", "sb", &EntryPicks::default());
    let p = picks(&[&tdd.id], &[]);
    let entries = skill_store::list(&settings);
    let ran = apply(home, &dir, "sb", &entries, &p, Some(&claude()), true, 20).unwrap();
    assert!(ran.running);
    assert!(load(home, "sb").unwrap().unwrap().restart_pending);
    // Applied again while stopped: the files load on the next start.
    let stopped = apply(home, &dir, "sb", &entries, &p, Some(&claude()), false, 30).unwrap();
    assert!(!stopped.running);
    let saved = load(home, "sb").unwrap().unwrap();
    assert!(!saved.restart_pending);
    assert_eq!(saved.applied_ms, 30);
}

#[test]
fn start_clears_restart_pending() {
    let home = tempfile::tempdir().unwrap();
    let home = home.path();
    // No file: nothing to clear.
    assert!(!mark_started(home, "sb", 1).unwrap());
    let pending = SandboxSkills {
        restart_pending: true,
        applied_ms: 100,
        ..SandboxSkills::default()
    };
    save(home, "sb", &pending).unwrap();
    // A start asked for before the files were applied may not load them.
    assert!(!mark_started(home, "sb", 50).unwrap());
    assert!(load(home, "sb").unwrap().unwrap().restart_pending);
    assert!(mark_started(home, "sb", 100).unwrap());
    let saved = load(home, "sb").unwrap().unwrap();
    assert!(!saved.restart_pending);
    assert_eq!(saved.applied_ms, 100);
    assert!(!mark_started(home, "sb", 200).unwrap());
}

#[test]
fn unsupported_agent_reports_supported_false() {
    let home = tempfile::tempdir().unwrap();
    let home = home.path();
    let dir = home.join("sandboxes/sb");
    let omc = Target {
        agent_type: sandbox::AgentType::OhMyClaude,
        prompt: String::new(),
    };
    assert!(
        !view(home, &dir, "sb", &[], true, Some(&omc), false)
            .unwrap()
            .supported
    );
    assert!(
        view(home, &dir, "sb", &[], true, Some(&claude()), false)
            .unwrap()
            .supported
    );
    let goose = Target {
        agent_type: sandbox::AgentType::Goose,
        prompt: String::new(),
    };
    assert!(
        view(home, &dir, "sb", &[], true, Some(&goose), false)
            .unwrap()
            .supported
    );
}

#[test]
fn apply_recreate_removes_unpicked() {
    let home = tempfile::tempdir().unwrap();
    let home = home.path();
    let settings = settings_in(home);
    let tdd = add(&settings, home, "tdd", false);
    let review = add(&settings, home, "code-review", false);
    let dir = created(
        home,
        &settings,
        "claude",
        "sb",
        &picks(&[&tdd.id, &review.id], &[]),
    );
    let mine = dir.join("state/.claude/skills/mine/SKILL.md");
    std::fs::create_dir_all(mine.parent().unwrap()).unwrap();
    std::fs::write(&mine, "mine").unwrap();
    let previous = load(home, "sb").unwrap().unwrap();

    // The recreate: the same state/ folder, the picks without review.
    let p = picks(&[&tdd.id], &[]);
    let mut config = prepared_config("claude", "sb", p.clone());
    let record = prepare_create(home, &skill_store::list(&settings), &p, &mut config).unwrap();
    materialize(&home.join("sandboxes"), &config);
    finish_recreate(home, &dir, "sb", &previous.written, record, 77).unwrap();

    assert!(dir.join("state/.claude/skills/tdd/SKILL.md").is_file());
    assert!(!dir.join("state/.claude/skills/code-review").exists());
    assert_eq!(std::fs::read_to_string(&mine).unwrap(), "mine");
    let saved = load(home, "sb").unwrap().unwrap();
    assert_eq!(saved.written, [".claude/skills/tdd/SKILL.md"]);
    assert_eq!(saved.applied_ms, 77);
    assert!(!saved.restart_pending);
}

#[cfg(unix)]
#[test]
fn apply_error_keeps_manifest_complete() {
    let home = tempfile::tempdir().unwrap();
    let home = home.path();
    let settings = settings_in(home);
    let review = add(&settings, home, "code-review", false);
    let aa = add(&settings, home, "aa", false);
    let zz = add(&settings, home, "zz", false);
    let old_picks = picks(&[&review.id], &[]);
    let dir = created(home, &settings, "claude", "sb", &old_picks);
    // zz's file can't be written: its folder is read-only.
    use std::os::unix::fs::PermissionsExt;
    let blocked = dir.join("state/.claude/skills/zz");
    std::fs::create_dir_all(&blocked).unwrap();
    std::fs::set_permissions(&blocked, std::fs::Permissions::from_mode(0o555)).unwrap();

    let err = apply(
        home,
        &dir,
        "sb",
        &skill_store::list(&settings),
        &picks(&[&aa.id, &zz.id], &[]),
        Some(&claude()),
        true,
        50,
    )
    .unwrap_err();
    assert!(
        err.message.contains(".claude/skills/zz/SKILL.md"),
        "{}",
        err.message
    );
    // The old record, plus what was written before the error: nothing on
    // disk from the app is left unlisted, and zz (not written) is not listed.
    let saved = load(home, "sb").unwrap().unwrap();
    assert_eq!(saved.picks, old_picks);
    assert_eq!(
        saved.written,
        [
            ".claude/skills/aa/SKILL.md",
            ".claude/skills/code-review/SKILL.md"
        ]
    );
    assert!(!saved.restart_pending);
    assert_eq!(saved.applied_ms, 10);
    assert!(dir.join("state/.claude/skills/aa/SKILL.md").is_file());
    // The old skill is still there (deleting comes after every write).
    assert!(dir
        .join("state/.claude/skills/code-review/SKILL.md")
        .is_file());
    assert_eq!(std::fs::read_dir(&blocked).unwrap().count(), 0);
    std::fs::set_permissions(&blocked, std::fs::Permissions::from_mode(0o755)).unwrap();
}

#[test]
fn apply_rejects_path_escape() {
    let home = tempfile::tempdir().unwrap();
    let home = home.path();
    let settings = settings_in(home);
    let tdd = add(&settings, home, "tdd", false);
    let dir = created(home, &settings, "claude", "sb", &EntryPicks::default());
    let outside = home.join("outside.txt");
    std::fs::write(&outside, "keep").unwrap();
    // A manifest naming a path outside state/ is refused before anything
    // is written or deleted.
    let mut file = load(home, "sb").unwrap().unwrap();
    file.written = vec!["../../outside.txt".into()];
    save(home, "sb", &file).unwrap();
    let entries = skill_store::list(&settings);
    let p = picks(&[&tdd.id], &[]);
    let err = apply(home, &dir, "sb", &entries, &p, Some(&claude()), false, 1).unwrap_err();
    assert!(err.message.contains("../../outside.txt"), "{}", err.message);
    assert_eq!(std::fs::read_to_string(&outside).unwrap(), "keep");
    assert!(!dir.join("state/.claude/skills/tdd").exists());
    assert_eq!(load(home, "sb").unwrap().unwrap(), file);

    // A folder replaced by a link (the guest can write state/) is not
    // followed out of it.
    #[cfg(unix)]
    {
        save(home, "sb", &SandboxSkills::default()).unwrap();
        let elsewhere = home.join("elsewhere");
        std::fs::create_dir_all(&elsewhere).unwrap();
        let skills = dir.join("state/.claude/skills");
        let _ = std::fs::remove_dir_all(&skills);
        std::os::unix::fs::symlink(&elsewhere, &skills).unwrap();
        let err = apply(home, &dir, "sb", &entries, &p, Some(&claude()), false, 1).unwrap_err();
        assert!(err.message.contains(".claude/skills"), "{}", err.message);
        assert_eq!(std::fs::read_dir(&elsewhere).unwrap().count(), 0);
    }
    // Windows: the same with a junction (no privilege needed).
    #[cfg(windows)]
    {
        save(home, "sb", &SandboxSkills::default()).unwrap();
        let elsewhere = home.join("elsewhere");
        std::fs::create_dir_all(&elsewhere).unwrap();
        let skills = dir.join("state/.claude/skills");
        let _ = std::fs::remove_dir_all(&skills);
        crate::test_links::junction(&elsewhere, &skills);
        let err = apply(home, &dir, "sb", &entries, &p, Some(&claude()), false, 1).unwrap_err();
        assert!(err.message.contains(".claude/skills"), "{}", err.message);
        assert_eq!(std::fs::read_dir(&elsewhere).unwrap().count(), 0);
    }
}

#[test]
fn pending_changes_counts_content_update() {
    let home = tempfile::tempdir().unwrap();
    let home = home.path();
    let settings = settings_in(home);
    let tdd = add(&settings, home, "tdd", false);
    let other = add(&settings, home, "other", false);
    let dir = created(home, &settings, "claude", "sb", &picks(&[&tdd.id], &[]));
    let pending = |settings: &SettingsStore| {
        view(
            home,
            &dir,
            "sb",
            &skill_store::list(settings),
            true,
            Some(&claude()),
            false,
        )
        .unwrap()
        .pending_changes
    };
    assert_eq!(pending(&settings), 0);
    // The store's content changed (an edit or a catalog update).
    skill_store::save(
        &settings,
        home,
        SkillInput {
            id: Some(tdd.id.clone()),
            name: "tdd".into(),
            description: "tdd skill".into(),
            when_to_use: String::new(),
            allowed_tools: Vec::new(),
            paths: Vec::new(),
            body: "# tdd\n\nDo it differently.\n".into(),
            default: false,
        },
    )
    .unwrap();
    assert_eq!(pending(&settings), 1);
    // A new default it does not exclude is a change too.
    skill_store::set_default(&settings, &other.id, true).unwrap();
    assert_eq!(pending(&settings), 2);
    let v = view(
        home,
        &dir,
        "sb",
        &skill_store::list(&settings),
        true,
        Some(&claude()),
        false,
    )
    .unwrap();
    assert!(v.managed);
    assert_eq!(v.effective.len(), 2);
    assert!(v.readonly_files.is_empty());
    // The view names them: one id per skill, sorted.
    let mut want = vec![tdd.id.clone(), other.id.clone()];
    want.sort();
    assert_eq!(v.pending_ids, want);
}

/// Saving picks without applying them (before a Recreate from the panel's
/// error dialog) keeps the files and the applied record: the view counts
/// the change as pending, and a recreate reads the new picks.
#[test]
fn save_picks_records_the_picks_without_writing_files() {
    let home = tempfile::tempdir().unwrap();
    let home = home.path();
    let settings = settings_in(home);
    let tdd = add(&settings, home, "tdd", false);
    let lint = add(&settings, home, "lint", false);
    let dir = created(home, &settings, "claude", "sb", &picks(&[&tdd.id], &[]));
    let before = load(home, "sb").unwrap().unwrap();
    save_picks(home, "sb", &picks(&[&lint.id], &[]), None).unwrap();
    let after = load(home, "sb").unwrap().unwrap();
    assert_eq!(after.picks, picks(&[&lint.id], &[]));
    assert_eq!(after.written, before.written);
    assert_eq!(after.applied_hashes, before.applied_hashes);
    assert_eq!(after.applied_ms, before.applied_ms);
    // No skill file was written or deleted.
    assert!(dir.join("state/.claude/skills/tdd/SKILL.md").is_file());
    assert!(!dir.join("state/.claude/skills/lint").exists());
    let v = view(
        home,
        &dir,
        "sb",
        &skill_store::list(&settings),
        true,
        Some(&claude()),
        false,
    )
    .unwrap();
    let mut want = vec![tdd.id.clone(), lint.id.clone()];
    want.sort();
    assert_eq!(v.pending_ids, want);
    assert_eq!(v.pending_changes, 2);
    assert_eq!(
        load_for_recreate(home, "sb").unwrap().unwrap().picks,
        picks(&[&lint.id], &[])
    );
    // A sandbox with no record gets one with just the picks.
    save_picks(home, "fresh", &picks(&[&tdd.id], &[]), None).unwrap();
    let fresh = load(home, "fresh").unwrap().unwrap();
    assert_eq!(fresh.picks, picks(&[&tdd.id], &[]));
    assert!(fresh.written.is_empty());
}

#[test]
fn a_sandbox_the_app_did_not_create_is_adopted_with_its_own_files_as_sandbox_yml() {
    let home = tempfile::tempdir().unwrap();
    let home = home.path();
    let dir = home.join("sandboxes/yml");
    for name in ["lint", "deploy"] {
        let f = dir.join(format!("state/.claude/skills/{name}/SKILL.md"));
        std::fs::create_dir_all(f.parent().unwrap()).unwrap();
        std::fs::write(f, "x").unwrap();
    }
    std::fs::create_dir_all(dir.join("state/.claude/skills/empty")).unwrap();
    let v = view(home, &dir, "yml", &[], false, Some(&claude()), false).unwrap();
    assert!(v.managed, "its skills can be managed");
    assert_eq!(v.readonly_files, ["deploy", "lint"]);
    assert_eq!(v.pending_changes, 0);
    assert!(v.effective.is_empty());
    // Only the view: no record is written until a change.
    assert!(load(home, "yml").unwrap().is_none());
}

#[test]
fn adoption_counts_a_store_skill_the_sandbox_has_and_excludes_missing_defaults() {
    let home = tempfile::tempdir().unwrap();
    let home = home.path();
    let settings = settings_in(home);
    let tdd = add(&settings, home, "tdd", true);
    let review = add(&settings, home, "code-review", true);
    let pdf = add(&settings, home, "pdf", false);
    let entries = skill_store::list(&settings);
    // A sandbox the app did not create that has tdd's and pdf's files
    // (byte for byte) and one of its own.
    let dir = home.join("sandboxes/cli");
    let state = dir.join("state");
    for e in [&tdd, &pdf] {
        let mut def = skill_store::content(home, &e.id).unwrap();
        def.name = e.name.clone();
        for (rel, bytes) in claude().files(&[def]) {
            let f = state.join(rel);
            std::fs::create_dir_all(f.parent().unwrap()).unwrap();
            std::fs::write(f, bytes).unwrap();
        }
    }
    let mine = state.join(".claude/skills/mine/SKILL.md");
    std::fs::create_dir_all(mine.parent().unwrap()).unwrap();
    std::fs::write(&mine, "mine").unwrap();

    let rec = adopt(home, &dir, &entries, &claude()).unwrap();
    assert_eq!(rec.picks, picks(&[&pdf.id], &[&review.id]));
    assert_eq!(rec.yml, ["mine"]);
    assert_eq!(rec.applied_hashes.len(), 2);
    let v = view(home, &dir, "cli", &entries, false, Some(&claude()), false).unwrap();
    assert_eq!(v.pending_changes, 0, "nothing staged until a box is ticked");

    // Applied from that record: code-review is written, mine stays.
    save(home, "cli", &rec).unwrap();
    let all = picks(&[&pdf.id], &[]);
    apply(home, &dir, "cli", &entries, &all, Some(&claude()), false, 5).unwrap();
    assert!(state.join(".claude/skills/code-review/SKILL.md").is_file());
    assert_eq!(std::fs::read_to_string(&mine).unwrap(), "mine");
    assert_eq!(load(home, "cli").unwrap().unwrap().yml, ["mine"]);
}

#[test]
fn a_goose_sandbox_the_app_did_not_create_stays_read_only() {
    let home = tempfile::tempdir().unwrap();
    let home = home.path();
    let dir = home.join("sandboxes/g");
    let hints = dir.join("state/.config_goose/.goosehints");
    std::fs::create_dir_all(hints.parent().unwrap()).unwrap();
    std::fs::write(&hints, "theirs").unwrap();
    let goose = Target {
        agent_type: sandbox::AgentType::Goose,
        prompt: String::new(),
    };
    assert!(adopt(home, &dir, &[], &goose).is_none());
    let v = view(home, &dir, "g", &[], false, Some(&goose), false).unwrap();
    assert!(!v.managed);
    assert_eq!(v.readonly_files, [".goosehints"]);
}

#[test]
fn drop_skill_skips_unreadable_files() {
    let home = tempfile::tempdir().unwrap();
    let home = home.path();
    let rec = SandboxSkills {
        picks: picks(&["gone"], &[]),
        ..SandboxSkills::default()
    };
    save(home, "a-bad", &rec).unwrap();
    std::fs::write(path(home, "a-bad").unwrap(), "{").unwrap();
    save(home, "b-ok", &rec).unwrap();
    let dropped = drop_skill(home, "gone").unwrap();
    assert_eq!(dropped.updated, ["b-ok"]);
    assert_eq!(dropped.unreadable, ["a-bad"]);
}

#[test]
fn target_comes_from_the_saved_request() {
    let req = NewAgentReq {
        agent: "goose".into(),
        headless_prompt: Some("fix it".into()),
        ..NewAgentReq::default()
    };
    let t = Target::of(Some(&req), None).unwrap();
    assert_eq!(t.agent_type, sandbox::AgentType::Goose);
    assert_eq!(t.prompt, "fix it");
    let t = Target::of(None, Some("oh-my-claude")).unwrap();
    assert_eq!(t.agent_type, sandbox::AgentType::OhMyClaude);
    // No agent, or one that is not known (a custom image or a registry
    // agent's name): never guessed.
    assert_eq!(Target::of(None, None), None);
    assert_eq!(Target::of(None, Some("my-reviewer")), None);
}

#[test]
fn a_damaged_file_on_recreate_says_what_to_do() {
    let home = tempfile::tempdir().unwrap();
    let home = home.path();
    assert!(load_for_recreate(home, "sb").unwrap().is_none());
    save(home, "sb", &SandboxSkills::default()).unwrap();
    std::fs::write(path(home, "sb").unwrap(), "{").unwrap();
    let err = load_for_recreate(home, "sb").unwrap_err();
    assert!(
        err.message.contains("sb.json can't be read"),
        "{}",
        err.message
    );
    assert!(
        err.message.ends_with(
            "Delete it, then pick the sandbox's skills again and Apply them (an imported sandbox: import its sandbox.yml again)."
        ),
        "{}",
        err.message
    );
}

// ── Fix round: links, foreign files, starts outside the app ─────────────

#[cfg(unix)]
#[test]
fn a_planted_link_at_the_temp_or_target_path_is_never_followed() {
    let home = tempfile::tempdir().unwrap();
    let home = home.path();
    let settings = settings_in(home);
    let tdd = add(&settings, home, "tdd", false);
    let dir = created(home, &settings, "claude", "sb", &EntryPicks::default());
    let outside = home.join("outside.txt");
    std::fs::write(&outside, "keep").unwrap();
    let folder = dir.join("state/.claude/skills/tdd");
    std::fs::create_dir_all(&folder).unwrap();
    // The temp name an earlier build used (`.<name>.<pid>.tmp`).
    let old_tmp = folder.join(format!(".SKILL.md.{}.tmp", std::process::id()));
    std::os::unix::fs::symlink(&outside, &old_tmp).unwrap();
    let entries = skill_store::list(&settings);
    let p = picks(&[&tdd.id], &[]);
    apply(home, &dir, "sb", &entries, &p, Some(&claude()), false, 1).unwrap();
    assert_eq!(std::fs::read_to_string(&outside).unwrap(), "keep");
    let written = folder.join("SKILL.md");
    assert!(!std::fs::symlink_metadata(&written)
        .unwrap()
        .file_type()
        .is_symlink());

    // The target itself replaced by a link: refused, naming it.
    std::fs::remove_file(&written).unwrap();
    std::os::unix::fs::symlink(&outside, &written).unwrap();
    let err = apply(home, &dir, "sb", &entries, &p, Some(&claude()), false, 2).unwrap_err();
    assert!(
        err.message.contains(".claude/skills/tdd/SKILL.md"),
        "{}",
        err.message
    );
    assert_eq!(std::fs::read_to_string(&outside).unwrap(), "keep");
    assert_eq!(load(home, "sb").unwrap().unwrap().applied_ms, 1);
}

#[cfg(unix)]
#[test]
fn write_atomic_refuses_a_link_at_the_target() {
    let root = tempfile::tempdir().unwrap();
    let outside = root.path().join("outside");
    std::fs::write(&outside, "keep").unwrap();
    let target = root.path().join("t");
    std::os::unix::fs::symlink(&outside, &target).unwrap();
    assert!(write_atomic(&target, b"new").is_err());
    assert_eq!(std::fs::read_to_string(&outside).unwrap(), "keep");
    // No temp file is left behind.
    assert_eq!(std::fs::read_dir(root.path()).unwrap().count(), 2);
}

/// Windows: a link planted at the old temp name is left alone, and a
/// link at the target is refused, naming it (junctions; a file symlink too
/// when this user may create one).
#[cfg(windows)]
#[test]
fn a_planted_link_at_the_temp_or_target_path_is_never_followed_on_windows() {
    use crate::test_links::{file_link, junction};
    let home = tempfile::tempdir().unwrap();
    let home = home.path();
    let settings = settings_in(home);
    let tdd = add(&settings, home, "tdd", false);
    let dir = created(home, &settings, "claude", "sb", &EntryPicks::default());
    let outside = home.join("outside");
    std::fs::create_dir_all(&outside).unwrap();
    let folder = dir.join("state/.claude/skills/tdd");
    std::fs::create_dir_all(&folder).unwrap();
    let old_tmp = folder.join(format!(".SKILL.md.{}.tmp", std::process::id()));
    junction(&outside, &old_tmp);
    let entries = skill_store::list(&settings);
    let p = picks(&[&tdd.id], &[]);
    apply(home, &dir, "sb", &entries, &p, Some(&claude()), false, 1).unwrap();
    assert_eq!(std::fs::read_dir(&outside).unwrap().count(), 0);
    let written = folder.join("SKILL.md");
    assert!(!std::fs::symlink_metadata(&written)
        .unwrap()
        .file_type()
        .is_symlink());

    // The target itself replaced by a junction: refused, naming it.
    std::fs::remove_file(&written).unwrap();
    junction(&outside, &written);
    let err = apply(home, &dir, "sb", &entries, &p, Some(&claude()), false, 2).unwrap_err();
    assert!(
        err.message.contains(".claude/skills/tdd/SKILL.md"),
        "{}",
        err.message
    );
    assert_eq!(std::fs::read_dir(&outside).unwrap().count(), 0);
    assert_eq!(load(home, "sb").unwrap().unwrap().applied_ms, 1);

    // A file symlink at the target, where this user may create one.
    std::fs::remove_dir(&written).unwrap();
    let secret = home.join("outside.txt");
    std::fs::write(&secret, "keep").unwrap();
    if file_link(&secret, &written) {
        let err = apply(home, &dir, "sb", &entries, &p, Some(&claude()), false, 3).unwrap_err();
        assert!(err.message.contains("SKILL.md"), "{}", err.message);
        assert_eq!(std::fs::read_to_string(&secret).unwrap(), "keep");
    }
}

/// Windows: `write_atomic` never writes through a link at the target.
#[cfg(windows)]
#[test]
fn write_atomic_refuses_a_link_at_the_target_on_windows() {
    let root = tempfile::tempdir().unwrap();
    let outside = root.path().join("outside");
    std::fs::create_dir(&outside).unwrap();
    let target = root.path().join("t");
    crate::test_links::junction(&outside, &target);
    assert!(write_atomic(&target, b"new").is_err());
    assert_eq!(std::fs::read_dir(&outside).unwrap().count(), 0);
    // No temp file is left behind.
    assert_eq!(std::fs::read_dir(root.path()).unwrap().count(), 2);
    let secret = root.path().join("secret.txt");
    std::fs::write(&secret, "keep").unwrap();
    let link = root.path().join("l");
    if crate::test_links::file_link(&secret, &link) {
        assert!(write_atomic(&link, b"new").is_err());
        assert_eq!(std::fs::read_to_string(&secret).unwrap(), "keep");
    }
}

#[test]
fn apply_refuses_a_skill_the_sandbox_already_has() {
    let home = tempfile::tempdir().unwrap();
    let home = home.path();
    let settings = settings_in(home);
    let aa = add(&settings, home, "aa", false);
    let tdd = add(&settings, home, "tdd", false);
    let dir = created(home, &settings, "claude", "sb", &EntryPicks::default());
    let mine = dir.join("state/.claude/skills/tdd/SKILL.md");
    std::fs::create_dir_all(mine.parent().unwrap()).unwrap();
    std::fs::write(&mine, "mine").unwrap();
    let before = load(home, "sb").unwrap().unwrap();
    let err = apply(
        home,
        &dir,
        "sb",
        &skill_store::list(&settings),
        &picks(&[&aa.id, &tdd.id], &[]),
        Some(&claude()),
        false,
        5,
    )
    .unwrap_err();
    assert!(
        err.message.contains(
            ".claude/skills/tdd/SKILL.md already exists in the sandbox and was not added by the app"
        ),
        "{}",
        err.message
    );
    assert!(err.message.contains("tdd"), "{}", err.message);
    assert_eq!(std::fs::read_to_string(&mine).unwrap(), "mine");
    // Nothing was written, the record is unchanged.
    assert!(!dir.join("state/.claude/skills/aa").exists());
    assert_eq!(load(home, "sb").unwrap().unwrap(), before);
}

#[test]
fn apply_adopts_an_identical_file_it_did_not_list() {
    let home = tempfile::tempdir().unwrap();
    let home = home.path();
    let settings = settings_in(home);
    let tdd = add(&settings, home, "tdd", false);
    let p = picks(&[&tdd.id], &[]);
    let dir = created(home, &settings, "claude", "sb", &p);
    // The record lost its list (a replaced file): the app's own file has
    // exactly the bytes Apply makes, so it is taken back.
    save(home, "sb", &SandboxSkills::default()).unwrap();
    let r = apply(
        home,
        &dir,
        "sb",
        &skill_store::list(&settings),
        &p,
        Some(&claude()),
        false,
        6,
    )
    .unwrap();
    assert_eq!(r.written, 1);
    assert_eq!(
        load(home, "sb").unwrap().unwrap().written,
        [".claude/skills/tdd/SKILL.md"]
    );
}

#[test]
fn recreate_refuses_a_foreign_skill_or_a_link() {
    let home = tempfile::tempdir().unwrap();
    let home = home.path();
    let settings = settings_in(home);
    let tdd = add(&settings, home, "tdd", false);
    let review = add(&settings, home, "code-review", false);
    let dir = created(home, &settings, "claude", "sb", &picks(&[&tdd.id], &[]));
    let previous = load(home, "sb").unwrap().unwrap().written;
    let p = picks(&[&tdd.id, &review.id], &[]);
    let config = |p: &EntryPicks| {
        let mut config = prepared_config("claude", "sb", p.clone());
        prepare_create(home, &skill_store::list(&settings), p, &mut config).unwrap();
        config
    };
    // Its own files, and a new skill with no file yet: fine.
    check_recreate(&dir, &previous, &config(&p)).unwrap();
    // The sandbox's own code-review skill: refused, naming it.
    let mine = dir.join("state/.claude/skills/code-review/SKILL.md");
    std::fs::create_dir_all(mine.parent().unwrap()).unwrap();
    std::fs::write(&mine, "mine").unwrap();
    let err = check_recreate(&dir, &previous, &config(&p)).unwrap_err();
    assert!(
        err.message
            .contains(".claude/skills/code-review/SKILL.md already exists in the sandbox"),
        "{}",
        err.message
    );
    std::fs::remove_file(&mine).unwrap();
    // A listed file replaced by a link: refused (the create writes through
    // links).
    #[cfg(unix)]
    {
        let outside = home.join("outside.txt");
        std::fs::write(&outside, "keep").unwrap();
        let tdd_file = dir.join("state/.claude/skills/tdd/SKILL.md");
        std::fs::remove_file(&tdd_file).unwrap();
        std::os::unix::fs::symlink(&outside, &tdd_file).unwrap();
        let err = check_recreate(&dir, &previous, &config(&p)).unwrap_err();
        assert!(err.message.contains("is a link"), "{}", err.message);
    }
    // Windows: a junction where the file was.
    #[cfg(windows)]
    {
        let outside = home.join("outside");
        std::fs::create_dir_all(&outside).unwrap();
        let tdd_file = dir.join("state/.claude/skills/tdd/SKILL.md");
        std::fs::remove_file(&tdd_file).unwrap();
        crate::test_links::junction(&outside, &tdd_file);
        let err = check_recreate(&dir, &previous, &config(&p)).unwrap_err();
        assert!(err.message.contains("is a link"), "{}", err.message);
    }
}

#[test]
fn view_clears_restart_pending_after_a_start_outside_the_app() {
    let home = tempfile::tempdir().unwrap();
    let home = home.path();
    let dir = home.join("sandboxes/sb");
    std::fs::create_dir_all(&dir).unwrap();
    let applied_ms = 1_700_000_000_000u64;
    save(
        home,
        "sb",
        &SandboxSkills {
            restart_pending: true,
            applied_ms,
            ..SandboxSkills::default()
        },
    )
    .unwrap();
    let state = |at: &str| {
        let json = format!(
            r#"{{"sandbox_name":"sb","state":"running","pid":null,"exit_code":null,"started_at":"{at}","config_hash":"h"}}"#
        );
        std::fs::write(dir.join("state.json"), json).unwrap();
    };
    let rfc = |ms: u64| {
        chrono::DateTime::from_timestamp_millis(i64::try_from(ms).unwrap())
            .unwrap()
            .to_rfc3339()
    };
    // Started before the Apply: still owed.
    state(&rfc(applied_ms - 5_000));
    assert!(
        view(home, &dir, "sb", &[], true, Some(&claude()), false)
            .unwrap()
            .restart_pending
    );
    assert!(load(home, "sb").unwrap().unwrap().restart_pending);
    // Started after it (the TUI, the CLI, a start while the app was closed).
    state(&rfc(applied_ms + 5_000));
    assert!(
        !view(home, &dir, "sb", &[], true, Some(&claude()), false)
            .unwrap()
            .restart_pending
    );
    assert!(!load(home, "sb").unwrap().unwrap().restart_pending);
}

#[cfg(unix)]
#[test]
fn a_fifo_at_a_skill_path_is_refused_without_reading_it() {
    let home = tempfile::tempdir().unwrap();
    let home = home.path();
    let settings = settings_in(home);
    let tdd = add(&settings, home, "tdd", false);
    let dir = created(home, &settings, "claude", "sb", &EntryPicks::default());
    let fifo = dir.join("state/.claude/skills/tdd/SKILL.md");
    std::fs::create_dir_all(fifo.parent().unwrap()).unwrap();
    let c = std::ffi::CString::new(fifo.to_str().unwrap()).unwrap();
    assert_eq!(unsafe { libc::mkfifo(c.as_ptr(), 0o644) }, 0);
    let p = picks(&[&tdd.id], &[]);
    let entries = skill_store::list(&settings);
    // Listed or not, a FIFO is refused up front (a read would block).
    for written in [Vec::new(), vec![".claude/skills/tdd/SKILL.md".to_string()]] {
        save(
            home,
            "sb",
            &SandboxSkills {
                written,
                ..SandboxSkills::default()
            },
        )
        .unwrap();
        let err = apply(home, &dir, "sb", &entries, &p, Some(&claude()), false, 1).unwrap_err();
        assert!(
            err.message
                .contains(".claude/skills/tdd/SKILL.md in the sandbox is not a regular file"),
            "{}",
            err.message
        );
    }
    assert!(std::fs::symlink_metadata(&fifo)
        .unwrap()
        .file_type()
        .is_fifo());
    // A folder in its place too.
    std::fs::remove_file(&fifo).unwrap();
    std::fs::create_dir_all(&fifo).unwrap();
    let mut config = prepared_config("claude", "sb", p.clone());
    prepare_create(home, &entries, &p, &mut config).unwrap();
    let err = check_recreate(&dir, &[], &config).unwrap_err();
    assert!(
        err.message.contains("not a regular file"),
        "{}",
        err.message
    );
}

#[test]
fn apply_refuses_a_damaged_record() {
    let home = tempfile::tempdir().unwrap();
    let home = home.path();
    let settings = settings_in(home);
    let tdd = add(&settings, home, "tdd", false);
    let dir = created(home, &settings, "claude", "sb", &picks(&[&tdd.id], &[]));
    std::fs::write(path(home, "sb").unwrap(), "{").unwrap();
    let entries = skill_store::list(&settings);
    let err = apply(
        home,
        &dir,
        "sb",
        &entries,
        &EntryPicks::default(),
        Some(&claude()),
        false,
        5,
    )
    .unwrap_err();
    assert_eq!(err.code, crate::error::ApiErrorCode::Conflict);
    assert!(err.message.contains("Delete it"), "{}", err.message);
    // Nothing changed: the file stays damaged, the skill file stays.
    assert_eq!(
        std::fs::read_to_string(path(home, "sb").unwrap()).unwrap(),
        "{"
    );
    assert!(dir.join("state/.claude/skills/tdd/SKILL.md").is_file());
}

#[test]
fn readonly_whole_file_agents_list_their_file() {
    let home = tempfile::tempdir().unwrap();
    let home = home.path();
    let dir = home.join("sandboxes/sb");
    for (agent_type, rel, name) in [
        (
            sandbox::AgentType::Goose,
            ".config_goose/.goosehints",
            ".goosehints",
        ),
        (
            sandbox::AgentType::Aider,
            ".aider/CONVENTIONS.md",
            "CONVENTIONS.md",
        ),
    ] {
        let target = Target {
            agent_type,
            prompt: String::new(),
        };
        let v = view(home, &dir, "sb", &[], false, Some(&target), false).unwrap();
        assert!(v.readonly_files.is_empty(), "no file yet");
        let file = dir.join("state").join(rel);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(&file, "hints").unwrap();
        let v = view(home, &dir, "sb", &[], false, Some(&target), false).unwrap();
        assert_eq!(v.readonly_files, [name]);
    }
}

#[test]
fn records_keep_the_agent_type() {
    let home = tempfile::tempdir().unwrap();
    let home = home.path();
    let settings = settings_in(home);
    let tdd = add(&settings, home, "tdd", false);
    created(home, &settings, "codex", "sb", &picks(&[&tdd.id], &[]));
    let saved = load(home, "sb").unwrap().unwrap();
    assert_eq!(saved.agent_type, Some(sandbox::AgentType::Codex));
    // A recreate keeps it (the plan's type).
    let mut config = prepared_config("codex", "sb", saved.picks.clone());
    let entries = skill_store::list(&settings);
    let again = prepare_recreate(home, &entries, &saved, &mut config).unwrap();
    assert_eq!(again.agent_type, Some(sandbox::AgentType::Codex));
    // Saving picks only (an import that started it) sets it when given.
    save_picks(
        home,
        "fresh",
        &EntryPicks::default(),
        Some(sandbox::AgentType::Cursor),
    )
    .unwrap();
    assert_eq!(
        load(home, "fresh").unwrap().unwrap().agent_type,
        Some(sandbox::AgentType::Cursor)
    );
    save_picks(home, "fresh", &EntryPicks::default(), None).unwrap();
    assert_eq!(
        load(home, "fresh").unwrap().unwrap().agent_type,
        Some(sandbox::AgentType::Cursor),
        "kept"
    );
}

#[test]
fn apply_uses_the_records_agent_over_the_callers() {
    let home = tempfile::tempdir().unwrap();
    let home = home.path();
    let settings = settings_in(home);
    let tdd = add(&settings, home, "tdd", false);
    let review = add(&settings, home, "code-review", false);
    let dir = created(home, &settings, "codex", "sb", &picks(&[&tdd.id], &[]));
    let before = load(home, "sb").unwrap().unwrap().written;
    assert!(!before.is_empty() && before.iter().all(|p| !p.starts_with(".claude/")));
    let entries = skill_store::list(&settings);
    let both = picks(&[&tdd.id, &review.id], &[]);
    // No pane, no request (the Sandboxes drawer), or a wrong guess.
    for target in [None, Some(&claude())] {
        let r = apply(home, &dir, "sb", &entries, &both, target, false, 7).unwrap();
        assert_eq!(r.removed, 0, "{target:?}");
        let saved = load(home, "sb").unwrap().unwrap();
        assert_eq!(saved.written.len(), 2, "{saved:?}");
        assert!(saved.written.iter().all(|p| !p.starts_with(".claude/")));
        for p in &saved.written {
            assert!(dir.join("state").join(p).is_file(), "{p}");
        }
        assert!(before.iter().all(|p| dir.join("state").join(p).is_file()));
        assert!(!dir.join("state/.claude/skills").exists());
    }
}

#[test]
fn apply_refuses_when_the_agent_is_unknown() {
    let home = tempfile::tempdir().unwrap();
    let home = home.path();
    let settings = settings_in(home);
    let tdd = add(&settings, home, "tdd", false);
    let dir = created(home, &settings, "codex", "sb", &picks(&[&tdd.id], &[]));
    // An older record, with no agent type.
    let mut rec = load(home, "sb").unwrap().unwrap();
    rec.agent_type = None;
    save(home, "sb", &rec).unwrap();
    let entries = skill_store::list(&settings);
    let err = apply(
        home,
        &dir,
        "sb",
        &entries,
        &EntryPicks::default(),
        None,
        false,
        7,
    )
    .unwrap_err();
    assert_eq!(err.code, crate::error::ApiErrorCode::Conflict);
    assert!(
        err.message.contains("can't tell which agent"),
        "{}",
        err.message
    );
    assert_eq!(load(home, "sb").unwrap().unwrap(), rec, "unchanged");
    for p in &rec.written {
        assert!(dir.join("state").join(p).is_file(), "{p} kept");
    }
}

#[test]
fn view_takes_the_records_agent_and_says_whether_it_can_recreate() {
    let home = tempfile::tempdir().unwrap();
    let home = home.path();
    let dir = home.join("sandboxes/sb");
    // No record and no known agent: no skill files it could get.
    let v = view(home, &dir, "sb", &[], true, None, false).unwrap();
    assert!(!v.supported);
    assert!(!v.can_recreate);
    save(
        home,
        "sb",
        &SandboxSkills {
            agent_type: Some(sandbox::AgentType::OhMyClaude),
            ..SandboxSkills::default()
        },
    )
    .unwrap();
    // The record's agent wins over the caller's.
    let v = view(home, &dir, "sb", &[], true, Some(&claude()), true).unwrap();
    assert!(!v.supported);
    assert!(v.can_recreate);
}

#[test]
fn agent_label_reads_the_sandbox_config() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    assert_eq!(agent_label(dir), None);
    std::fs::write(
        dir.join("config.json"),
        r#"{"name":"sb","labels":{"nanosb.agent":"cursor","nanosb.model":"m"}}"#,
    )
    .unwrap();
    assert_eq!(agent_label(dir).as_deref(), Some("cursor"));
    std::fs::write(dir.join("config.json"), "{").unwrap();
    assert_eq!(agent_label(dir), None);
}
