//! ⌘K palette completions: every TUI slash command (`HELP_ENTRIES`) and its
//! arguments, from the shared `nanosb_commands::complete`. Navigation and
//! sandbox search are added by the WebView, which already has both.

use nanosb_commands::{complete, CompletionCtx, HELP_ENTRIES};
use serde::Serialize;
use tauri::State;
use ts_rs::TS;

use crate::commands::workspace::{Workspace, DESKTOP_THEMES};

/// Which palette group an item belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub enum PaletteGroup {
    Command,
    Argument,
}

/// One palette row.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct PaletteItem {
    pub group: PaletteGroup,
    /// The input line choosing this item produces (`/kill claude-a3f9c1`).
    pub insert: String,
    /// Command pattern (`/close [n|name]`) or argument (`claude-a3f9c1`).
    pub label: String,
    pub detail: String,
    /// For an argument: the command it belongs to (`/kill`).
    pub command: Option<String>,
    /// For a pane argument: the pane it names.
    pub pane_id: Option<u32>,
}

/// The `/help` pattern of command `name` (`/close` → `/close [n|name]`).
fn pattern_of(name: &str) -> String {
    HELP_ENTRIES
        .iter()
        .find(|e| e.pattern.split_whitespace().next() == Some(name))
        .map(|e| e.pattern.to_string())
        .unwrap_or_else(|| name.to_string())
}

/// Palette items for `input`, with `panes` as `(pane id, sandbox)` in pane
/// order (the order `/kill <n>` counts in). While a command name is typed,
/// the first match's arguments are listed too (sketch: `/k` → `/kill`, then
/// "Arguments for /kill").
pub fn palette_items(input: &str, panes: &[(u32, String)]) -> Vec<PaletteItem> {
    let ctx = CompletionCtx {
        panels: panes
            .iter()
            .enumerate()
            .map(|(i, (_, sandbox))| (i, sandbox.clone()))
            .collect(),
        agents: nanosb_commands::SUPPORTED_AGENTS
            .iter()
            .map(|a| a.to_string())
            .collect(),
        themes: DESKTOP_THEMES.iter().map(|t| t.to_string()).collect(),
    };
    let input = input.trim_start();
    if !input.starts_with('/') {
        return Vec::new();
    }
    let arguments = |cmd: &str, line: &str| -> Vec<PaletteItem> {
        complete(line, &ctx)
            .into_iter()
            .map(|c| {
                let pane_id = panes
                    .iter()
                    .enumerate()
                    .find(|(i, (_, sandbox))| *sandbox == c.label || i.to_string() == c.label)
                    .map(|(_, (id, _))| *id);
                PaletteItem {
                    group: PaletteGroup::Argument,
                    insert: c.insert,
                    label: c.label,
                    detail: c.detail,
                    command: Some(cmd.to_string()),
                    pane_id,
                }
            })
            .collect()
    };
    match input.split_once(char::is_whitespace) {
        Some((cmd, _)) => arguments(cmd, input),
        None => {
            let commands: Vec<PaletteItem> = complete(input, &ctx)
                .into_iter()
                .map(|c| PaletteItem {
                    group: PaletteGroup::Command,
                    label: pattern_of(&c.label),
                    insert: c.insert,
                    detail: c.detail,
                    command: None,
                    pane_id: None,
                })
                .collect();
            let args = commands
                .first()
                .map(|first| arguments(&first.insert, &format!("{} ", first.insert)))
                .unwrap_or_default();
            commands.into_iter().chain(args).collect()
        }
    }
}

#[tauri::command]
pub fn palette_complete(ws: State<'_, Workspace>, input: String) -> Vec<PaletteItem> {
    let panes: Vec<(u32, String)> = ws
        .snapshot()
        .panes
        .into_iter()
        .map(|p| (p.id, p.sandbox))
        .collect();
    palette_items(&input, &panes)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn panes() -> Vec<(u32, String)> {
        vec![
            (1, "claude-a3f9c1".to_string()),
            (2, "codex-7be210".to_string()),
        ]
    }

    #[test]
    fn slash_k_lists_kill_and_its_pane_arguments() {
        let items = palette_items("/k", &panes());
        let kill = &items[0];
        assert_eq!(kill.group, PaletteGroup::Command);
        assert_eq!(kill.insert, "/kill");
        assert_eq!(kill.label, "/kill [n|name] [--keep-clone]");
        assert!(!kill.detail.is_empty());
        let args: Vec<&PaletteItem> = items
            .iter()
            .filter(|i| i.group == PaletteGroup::Argument)
            .collect();
        assert_eq!(args.len(), 2);
        assert_eq!(args[0].insert, "/kill claude-a3f9c1");
        assert_eq!(args[0].detail, "panel 0");
        assert_eq!(args[0].command.as_deref(), Some("/kill"));
        assert_eq!(args[1].pane_id, Some(2));
    }

    #[test]
    fn arguments_complete_after_the_command() {
        let items = palette_items("/add c", &[]);
        let inserts: Vec<&str> = items.iter().map(|i| i.insert.as_str()).collect();
        assert!(inserts.contains(&"/add claude"), "{inserts:?}");
        assert!(inserts.contains(&"/add codex"), "{inserts:?}");
        assert!(items.iter().all(|i| i.group == PaletteGroup::Argument));
        let themes = palette_items("/theme l", &[]);
        assert_eq!(themes[0].insert, "/theme light");
    }

    #[test]
    fn plain_text_has_no_command_items() {
        assert!(palette_items("hello", &panes()).is_empty());
        assert!(!palette_items("/", &panes()).is_empty(), "every command");
    }
}
