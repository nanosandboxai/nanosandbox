//! Read-only slash commands: `/logs [n]` (opens the Sandboxes drawer's Logs
//! tab), `/activity [n]`, `/disk`, `/skills show <name>`, `/agent list` and
//! `/agent show <name>`. The data comes from the code the TUI uses
//! ([`nanosb_host::disk`], [`sandbox::AgentsRegistryClient::load_default`]);
//! results render as tables and key/value details.

use std::path::Path;

use nanosb_host::disk;
use sandbox::AgentsRegistryClient;
use tauri::{AppHandle, Manager};

use super::workspace::{target, CommandOutcome, Field, Plan, Workspace};
use crate::error::{ApiError, ApiErrorCode};

/// `/logs` without a count shows this many lines first (the TUI's default).
pub const DEFAULT_LOG_TAIL: usize = 50;
/// The most lines `/logs n` asks for (the Logs tab keeps 2000).
pub const MAX_LOG_TAIL: usize = 2000;

/// `/activity` without a count shows this many events (the TUI's default).
pub const DEFAULT_ACTIVITY_EVENTS: usize = 20;

/// How much of an agent's prompt `/agent show` prints (like the TUI).
const PROMPT_PREVIEW: usize = 300;

/// Run a planned read-only command.
pub fn run(app: &AppHandle, plan: Plan) -> Result<CommandOutcome, ApiError> {
    match plan {
        Plan::Logs(count) => {
            let ws = app.state::<Workspace>();
            let sandbox = ws.sandbox_of(target(&ws, None)?)?;
            Ok(open_logs(sandbox, count))
        }
        Plan::Activity(count) => {
            let ws = app.state::<Workspace>();
            let sandbox = ws.sandbox_of(target(&ws, None)?)?;
            Ok(activity(&sandbox, count))
        }
        Plan::Disk => Ok(disk_table(&nanosb_host::supervisor::nanosb_home())),
        Plan::SkillsShow(name) => skill_details(&AgentsRegistryClient::load_default(), &name),
        Plan::AgentList => Ok(agent_table(&AgentsRegistryClient::load_default())),
        Plan::AgentInfo(name) => agent_details(&AgentsRegistryClient::load_default(), &name),
        other => Err(ApiError::internal(format!(
            "not an inspection command: {other:?}"
        ))),
    }
}

/// `/logs [n]`: the Logs tab for `sandbox`, starting with its last `n`
/// lines (default [`DEFAULT_LOG_TAIL`], at most [`MAX_LOG_TAIL`]).
pub fn open_logs(sandbox: String, count: Option<usize>) -> CommandOutcome {
    let tail = count.unwrap_or(DEFAULT_LOG_TAIL).clamp(1, MAX_LOG_TAIL);
    CommandOutcome::OpenLogs {
        sandbox,
        tail: tail as u32,
    }
}

/// `/activity [n]`: the last `n` recorded events (default
/// [`DEFAULT_ACTIVITY_EVENTS`]) and the detector's findings, as in the TUI.
pub fn activity(sandbox: &str, count: Option<usize>) -> CommandOutcome {
    CommandOutcome::Details {
        title: format!("Activity: {sandbox}"),
        fields: Vec::new(),
        body: Some(nanosb_host::activity::activity_summary(
            &nanosb_host::supervisor::sandbox_dir(sandbox),
            &nanosb_host::supervisor::nanosb_home().join("monitor"),
            count.unwrap_or(DEFAULT_ACTIVITY_EVENTS),
        )),
    }
}

/// `/disk`: the state directory's sizes under `root`.
pub fn disk_table(root: &Path) -> CommandOutcome {
    let usage = disk::usage(root);
    CommandOutcome::Table {
        title: "nanosb state disk usage".into(),
        columns: vec!["Directory".into(), "Size".into()],
        rows: usage
            .iter()
            .map(|(label, bytes)| vec![label.to_string(), disk::human_size(*bytes)])
            .collect(),
        note: Some(if usage.is_empty() {
            format!("Nothing under {} yet.", root.display())
        } else {
            format!("Under {}", root.display())
        }),
    }
}

fn not_found(msg: String) -> ApiError {
    ApiError::new(ApiErrorCode::NotFound, msg)
}

/// Add `key: value` when `value` is not empty.
fn push_field(fields: &mut Vec<Field>, key: &str, value: String) {
    if !value.is_empty() {
        fields.push(Field::new(key, value));
    }
}

/// `/skills show <name>`: the skill's facts and its content.
pub fn skill_details(
    registry: &AgentsRegistryClient,
    name: &str,
) -> Result<CommandOutcome, ApiError> {
    let skill = registry
        .resolve_skill(name)
        .map_err(|e| not_found(format!("Skill '{name}' not found: {e}")))?;
    let mut fields = Vec::new();
    push_field(&mut fields, "Description", skill.description);
    push_field(&mut fields, "Version", skill.version);
    push_field(&mut fields, "Tags", skill.tags.join(", "));
    Ok(CommandOutcome::Details {
        title: format!("Skill: {}", skill.name),
        fields,
        body: Some(skill.content),
    })
}

/// `/agent list`: every agent in the registry.
pub fn agent_table(registry: &AgentsRegistryClient) -> CommandOutcome {
    let agents = registry.list_agents();
    CommandOutcome::Table {
        title: "Available agents".into(),
        columns: vec!["Agent".into(), "Description".into(), "Tags".into()],
        rows: agents
            .iter()
            .map(|a| vec![a.name.clone(), a.description.clone(), a.tags.join(", ")])
            .collect(),
        note: agents
            .is_empty()
            .then(|| "No agents in registry.".to_string()),
    }
}

/// The first [`PROMPT_PREVIEW`] characters of `prompt`, `...` when cut.
fn preview(prompt: &str) -> String {
    match prompt.char_indices().nth(PROMPT_PREVIEW) {
        Some((cut, _)) => format!("{}...", &prompt[..cut]),
        None => prompt.to_string(),
    }
}

/// `/agent show <name>`: the agent's facts and (the start of) its prompt.
pub fn agent_details(
    registry: &AgentsRegistryClient,
    name: &str,
) -> Result<CommandOutcome, ApiError> {
    let agent = registry
        .resolve_agent(name)
        .map_err(|e| not_found(format!("Agent '{name}' not found: {e}")))?;
    let mut fields = Vec::new();
    push_field(&mut fields, "Description", agent.description);
    push_field(&mut fields, "Tags", agent.tags.join(", "));
    push_field(&mut fields, "Skills", agent.skills.join(", "));
    push_field(
        &mut fields,
        "MCPs",
        agent
            .mcps
            .iter()
            .map(|m| m.name.as_str())
            .collect::<Vec<_>>()
            .join(", "),
    );
    Ok(CommandOutcome::Details {
        title: format!("Agent: {}", agent.name),
        fields,
        body: (!agent.prompt.is_empty()).then(|| preview(&agent.prompt)),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A local registry with one agent and one skill (no network).
    fn registry() -> (tempfile::TempDir, AgentsRegistryClient) {
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path();
        std::fs::write(
            base.join("index.json"),
            r#"{
                "agents": [
                    { "name": "reviewer", "description": "Reviews code", "tags": ["review"], "path": "agents/reviewer.yaml" }
                ],
                "skills": [
                    { "name": "tdd", "description": "TDD", "tags": ["testing"], "path": "skills/tdd.md" }
                ]
            }"#,
        )
        .unwrap();
        std::fs::create_dir_all(base.join("agents")).unwrap();
        std::fs::create_dir_all(base.join("skills")).unwrap();
        std::fs::write(
            base.join("agents/reviewer.yaml"),
            format!(
                "metadata:\n  name: reviewer\n  description: Reviews code\n  tags: [review]\nspec:\n  prompt: \"{}\"\n  skills: [tdd]\n  mcps:\n    - name: github\n",
                "é".repeat(400)
            ),
        )
        .unwrap();
        std::fs::write(
            base.join("skills/tdd.md"),
            "---\nname: tdd\ndescription: TDD\nversion: \"1.0\"\ntags: [testing]\n---\n\n# TDD\n",
        )
        .unwrap();
        let client = AgentsRegistryClient::from_path(base).unwrap();
        (dir, client)
    }

    fn field<'a>(fields: &'a [Field], key: &str) -> Option<&'a str> {
        fields
            .iter()
            .find(|f| f.key == key)
            .map(|f| f.value.as_str())
    }

    #[test]
    fn logs_open_the_drawer_tab_with_a_bounded_tail() {
        assert_eq!(
            open_logs("sb".into(), None),
            CommandOutcome::OpenLogs {
                sandbox: "sb".into(),
                tail: 50
            }
        );
        assert_eq!(
            open_logs("sb".into(), Some(20)),
            CommandOutcome::OpenLogs {
                sandbox: "sb".into(),
                tail: 20
            }
        );
        let CommandOutcome::OpenLogs { tail, .. } = open_logs("sb".into(), Some(1_000_000)) else {
            panic!()
        };
        assert_eq!(tail as usize, MAX_LOG_TAIL);
    }

    #[test]
    fn disk_lists_the_state_dirs_sizes() {
        let root = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(root.path().join("sandboxes/a")).unwrap();
        // Whole 4 KiB blocks of data: sizes count allocated bytes.
        std::fs::write(root.path().join("sandboxes/a/x"), vec![1u8; 4096]).unwrap();
        let CommandOutcome::Table { rows, .. } = disk_table(root.path()) else {
            panic!("table")
        };
        assert_eq!(
            rows,
            vec![vec!["sandboxes".to_string(), "4.0 KiB".to_string()]]
        );
        let CommandOutcome::Table { rows, note, .. } = disk_table(&root.path().join("none")) else {
            panic!("table")
        };
        assert!(rows.is_empty());
        assert!(note.unwrap().starts_with("Nothing under"));
    }

    #[test]
    fn skills_and_agents_come_from_the_registry() {
        let (_dir, reg) = registry();
        let CommandOutcome::Details {
            title,
            fields,
            body,
        } = skill_details(&reg, "tdd").unwrap()
        else {
            panic!("details")
        };
        assert_eq!(title, "Skill: tdd");
        assert_eq!(field(&fields, "Version"), Some("1.0"));
        assert_eq!(field(&fields, "Tags"), Some("testing"));
        assert!(body.unwrap().contains("# TDD"));

        let CommandOutcome::Table { rows, note, .. } = agent_table(&reg) else {
            panic!("table")
        };
        assert_eq!(
            rows,
            vec![vec![
                "reviewer".to_string(),
                "Reviews code".to_string(),
                "review".to_string()
            ]]
        );
        assert_eq!(note, None);

        let CommandOutcome::Details { fields, body, .. } = agent_details(&reg, "reviewer").unwrap()
        else {
            panic!("details")
        };
        assert_eq!(field(&fields, "Skills"), Some("tdd"));
        assert_eq!(field(&fields, "MCPs"), Some("github"));
        let body = body.unwrap();
        assert_eq!(body.chars().count(), PROMPT_PREVIEW + 3, "char-safe cut");
        assert!(body.ends_with("..."));

        let err = agent_details(&reg, "nobody").unwrap_err();
        assert_eq!(err.code, ApiErrorCode::NotFound);
        assert!(err.message.starts_with("Agent 'nobody' not found"));
    }
}
