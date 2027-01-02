//! `/projects [forget <path>]`, `/project [n|path]` and `/destroy`.
//!
//! Projects are the TUI's registry (`~/.nanosandbox/projects.json`,
//! [`sandbox::ProjectRegistry`]) together with the desktop's
//! `recent.json` ([`crate::recent`]) — the two stores that already exist,
//! listed as one. `/project` selects the title bar's project (the Task 13
//! switcher) and registers it like the TUI does.
//!
//! `/destroy` is the TUI's full cleanup of *its own session*: every agent
//! the desktop created (New agent, `/add`) is killed and its project clone
//! torn down. Panes attached to sandboxes the desktop did not create are
//! never touched. The app stays open (the TUI also exits; a window does not).

use std::path::{Path, PathBuf};

use sandbox::ProjectRegistry;
use tauri::{AppHandle, Manager};

use super::workspace::{emit, message, pane_label, CommandOutcome, ConfirmAction, Plan, Workspace};
use crate::agents::{ProtocolKiller, Teardown};
use crate::error::{ApiError, ApiErrorCode};
use crate::persist::{desktop_dir, Persister, RECENT_FILE};

/// Where the two project stores live.
pub struct ProjectStores {
    /// The TUI's `projects.json`.
    pub registry: PathBuf,
    /// The desktop's `recent.json`.
    pub recent: PathBuf,
}

impl ProjectStores {
    /// The real stores (`~/.nanosandbox/projects.json`,
    /// `$NANOSB_HOME/desktop/recent.json`).
    pub fn default_paths() -> Self {
        Self {
            registry: ProjectRegistry::default_path(),
            recent: desktop_dir(&nanosb_host::supervisor::nanosb_home()).join(RECENT_FILE),
        }
    }
}

/// One project as `/projects` lists it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectItem {
    pub path: String,
    pub name: String,
    /// Unix epoch ms (0 = unknown).
    pub last_used_ms: u64,
}

/// Both stores' projects, deduplicated by path, most recent first.
pub fn list_projects(stores: &ProjectStores) -> Vec<ProjectItem> {
    let mut items: Vec<ProjectItem> = Vec::new();
    let mut add = |path: String, name: Option<String>, ms: u64| {
        let key = path.trim_end_matches('/').to_string();
        match items.iter_mut().find(|i| i.path == key) {
            Some(i) => i.last_used_ms = i.last_used_ms.max(ms),
            None => items.push(ProjectItem {
                name: name.unwrap_or_else(|| super::project::project_name(&key)),
                path: key,
                last_used_ms: ms,
            }),
        }
    };
    for e in ProjectRegistry::load_at(stores.registry.clone()).list() {
        let ms = u64::try_from(e.last_used.timestamp_millis()).unwrap_or(0);
        add(plain(&e.path), Some(e.display_name), ms);
    }
    for r in crate::recent::read(&stores.recent) {
        add(plain(&r.path), None, r.last_used_ms);
    }
    items.sort_by_key(|i| std::cmp::Reverse(i.last_used_ms));
    items
}

/// `5m ago`-style age, as the TUI's `/projects` prints it.
pub fn ago(now_ms: u64, then_ms: u64) -> String {
    if then_ms == 0 {
        return "—".into();
    }
    let secs = now_ms.saturating_sub(then_ms) / 1000;
    if secs < 60 {
        format!("{secs}s ago")
    } else if secs < 3600 {
        format!("{}m ago", secs / 60)
    } else if secs < 86_400 {
        format!("{}h ago", secs / 3600)
    } else {
        format!("{}d ago", secs / 86_400)
    }
}

pub fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn project_rows(items: &[ProjectItem], now: u64) -> Vec<Vec<String>> {
    items
        .iter()
        .enumerate()
        .map(|(i, p)| {
            vec![
                (i + 1).to_string(),
                p.name.clone(),
                p.path.clone(),
                ago(now, p.last_used_ms),
            ]
        })
        .collect()
}

fn project_columns() -> Vec<String> {
    vec![
        "#".into(),
        "Project".into(),
        "Path".into(),
        "Last used".into(),
    ]
}

/// `/projects`: every registered or recent project.
pub fn projects_table(stores: &ProjectStores, now: u64) -> CommandOutcome {
    let items = list_projects(stores);
    CommandOutcome::Table {
        title: "Registered projects".into(),
        columns: project_columns(),
        rows: project_rows(&items, now),
        note: items.is_empty().then(|| {
            "No projects registered. Use /project <path> or Launch agent to add one.".to_string()
        }),
    }
}

/// `/projects forget <path>`: drop `path` from both stores.
pub fn forget(stores: &ProjectStores, path: &str) -> Result<CommandOutcome, ApiError> {
    let mut registry = ProjectRegistry::load_at(stores.registry.clone());
    let from_registry = registry.forget(Path::new(path));
    if from_registry {
        // `forget` saves best-effort; save again to surface a failure.
        registry.save().map_err(|e| {
            ApiError::internal(format!("cannot save {}: {e}", stores.registry.display()))
        })?;
    }
    let from_recent = crate::recent::forget(&stores.recent, path).map_err(|e| {
        ApiError::internal(format!("cannot update {}: {e}", stores.recent.display()))
    })?;
    let from_own = crate::project_list::forget(stores, path)?;
    Ok(if from_registry || from_recent || from_own {
        CommandOutcome::ProjectsChanged {
            text: format!("Forgot project '{path}'."),
        }
    } else {
        message(format!("Project '{path}' was not in the registry."))
    })
}

/// `/project <n|path>` → the project directory (1-based `n` into
/// [`list_projects`]; a path must be an existing absolute directory, `~`
/// expanded).
pub fn resolve_project(stores: &ProjectStores, t: &str) -> Result<PathBuf, ApiError> {
    if let Ok(n) = t.parse::<usize>() {
        return list_projects(stores)
            .get(n.saturating_sub(1))
            .filter(|_| n > 0)
            .map(|p| PathBuf::from(&p.path))
            .ok_or_else(|| {
                ApiError::new(ApiErrorCode::NotFound, format!("No project number {n}."))
            });
    }
    let home_rest = t.strip_prefix("~/").or_else(|| {
        t.strip_prefix('~')
            .filter(|r| cfg!(windows) && r.starts_with('\\'))
            .map(|r| &r[1..])
    });
    let expanded = match home_rest {
        Some(rest) => crate::fsio::home_var()
            .map(|h| PathBuf::from(h).join(rest))
            .unwrap_or_else(|| PathBuf::from(t)),
        None => PathBuf::from(t),
    };
    if !expanded.is_absolute() {
        return Err(ApiError::new(
            ApiErrorCode::Conflict,
            format!("a project must be an absolute path: {t}"),
        ));
    }
    if !expanded.is_dir() {
        return Err(ApiError::new(
            ApiErrorCode::NotFound,
            format!("Not a directory: {t}"),
        ));
    }
    Ok(nanosb_platform::path::simplify(
        &expanded.canonicalize().unwrap_or(expanded),
    ))
}

/// `path` as shown and compared: without the `\\?\` prefix Windows'
/// `canonicalize` adds (the registry stores canonical paths); unchanged on
/// Unix.
fn plain(path: &str) -> String {
    nanosb_platform::path::simplify(Path::new(path))
        .to_string_lossy()
        .into_owned()
}

/// Register `path` (like the TUI) and list it as recent; the key it is
/// stored under.
pub fn add_project(stores: &ProjectStores, path: &Path, now: u64) -> Result<String, ApiError> {
    let mut registry = ProjectRegistry::load_at(stores.registry.clone());
    let key = plain(&registry.register(path));
    registry.save().map_err(|e| {
        ApiError::internal(format!("cannot save {}: {e}", stores.registry.display()))
    })?;
    crate::recent::record(&stores.recent, &key, now).map_err(|e| {
        ApiError::internal(format!("cannot update {}: {e}", stores.recent.display()))
    })?;
    Ok(key)
}

/// `/project <n|path>`: register the project (like the TUI), list it as
/// recent and select it in the title bar.
pub fn switch_project(
    ws: &Workspace,
    stores: &ProjectStores,
    t: &str,
    now: u64,
) -> Result<CommandOutcome, ApiError> {
    let path = resolve_project(stores, t)?;
    let key = add_project(stores, &path, now)?;
    super::project::check_project(&key)?;
    let home = nanosb_host::supervisor::nanosb_home();
    ws.select_project(Some(crate::project_list::id_of(&home, &key)));
    Ok(CommandOutcome::ProjectsChanged {
        text: format!(
            "Active project: {} ({key})",
            super::project::project_name(&key)
        ),
    })
}

/// `/project`: the active project and the list to pick from.
pub fn project_table(ws: &Workspace, stores: &ProjectStores, now: u64) -> CommandOutcome {
    let items = list_projects(stores);
    let active = ws
        .selected_project()
        .unwrap_or_else(|| "(all projects)".into());
    CommandOutcome::Table {
        title: format!("Active project: {active}"),
        columns: project_columns(),
        rows: project_rows(&items, now),
        note: Some(if items.is_empty() {
            "No projects registered. Use /project <path> to add one.".into()
        } else {
            "Use /project <n|path> to switch.".into()
        }),
    }
}

/// `/destroy`: what it would destroy, behind a confirm. Only panes the
/// desktop created are listed; attached panes are named as kept.
pub fn ask_destroy(ws: &Workspace) -> CommandOutcome {
    let mut ids = Vec::new();
    let mut items = Vec::new();
    let mut kept = Vec::new();
    for p in ws.panes() {
        let label = pane_label(ws, p.id);
        if !ws.is_created(p.id) {
            kept.push(format!("{label} ({})", p.sandbox));
            continue;
        }
        let clone = ws
            .with_project(p.id, |pp| pp.and_then(|pp| pp.mount.worktree_base.clone()))
            .ok()
            .flatten();
        items.push(match clone {
            Some(c) => format!("{label} · sandbox {} · clone {}", p.sandbox, c.display()),
            None => format!("{label} · sandbox {} · no project clone", p.sandbox),
        });
        ids.push(p.id);
    }
    let kept_note = if kept.is_empty() {
        String::new()
    } else {
        format!(
            " Kept (attached to sandboxes the desktop did not create): {}.",
            kept.join(", ")
        )
    };
    if ids.is_empty() {
        return message(format!(
            "Nothing to destroy: no agent in this workspace was created by the desktop app.{kept_note}"
        ));
    }
    CommandOutcome::Confirm {
        action: ConfirmAction::Destroy { pane_ids: ids.clone() },
        title: format!(
            "Destroy {} agent{}?",
            ids.len(),
            if ids.len() == 1 { "" } else { "s" }
        ),
        body: format!(
            "Each sandbox below is killed and its pane removed. Work in a project clone is committed and fetched back to the project's refs/nanosb/<id> before the clone is deleted. The app stays open.{kept_note}"
        ),
        items,
        confirm: "Destroy".into(),
    }
}

/// Run a confirmed `/destroy` on `ids`: each pane still present and created
/// by the desktop is killed and torn down by `kill` (`on_removed` runs for each one
/// removed); every pane gets a result row, failures included.
pub fn destroy_with(
    ws: &Workspace,
    ids: &[u32],
    kill: impl Fn(u32) -> Result<(String, Teardown), ApiError>,
    mut on_removed: impl FnMut(u32),
) -> CommandOutcome {
    let mut rows = Vec::new();
    let mut failed = 0;
    for &id in ids {
        let Ok(sandbox) = ws.sandbox_of(id) else {
            rows.push(vec![
                format!("pane {id}"),
                "—".into(),
                "already gone".into(),
            ]);
            continue;
        };
        let label = pane_label(ws, id);
        if !ws.is_created(id) {
            rows.push(vec![label, sandbox, "kept: not created here".into()]);
            continue;
        }
        let result = match kill(id) {
            Ok((_, teardown)) => {
                on_removed(id);
                if matches!(teardown, Teardown::Failed { .. }) {
                    failed += 1;
                }
                teardown.message(&sandbox)
            }
            Err(e) => {
                failed += 1;
                // It says what was kept.
                format!("Kill failed: {}", e.message)
            }
        };
        rows.push(vec![label, sandbox, result]);
    }
    CommandOutcome::Table {
        title: if failed == 0 {
            format!("Destroyed {} agent(s)", rows.len())
        } else {
            format!("Destroy finished with {failed} failure(s)")
        },
        columns: vec!["Agent".into(), "Sandbox".into(), "Result".into()],
        rows,
        note: None,
    }
}

/// `command_confirm` for `/destroy`.
pub fn destroy(app: &AppHandle, ids: &[u32]) -> Result<CommandOutcome, ApiError> {
    let status = super::sandboxes::current_status(app)?;
    let killer = ProtocolKiller::new(status.helper_socket);
    let ws = app.state::<Workspace>();
    let ptys = app.state::<super::pty::PtyPanes>();
    // Like `/kill`, `/destroy` only stops: the sandboxes' records stay
    // (Remove and `/gc` forget them).
    let killer = crate::acting::ShownKiller {
        host: app,
        killer: &killer,
    };
    let out = destroy_with(
        &ws,
        ids,
        |id| {
            let discards = app.state::<super::workflow::Discards>();
            let _discard = discards.killing(id);
            killer.kill_pane(&ws, id)
        },
        |id| {
            ptys.close(id);
        },
    );
    emit(app);
    app.state::<crate::watchers::Watchers>().nudge();
    Ok(out)
}

/// Run `/projects`, `/project` or `/destroy`.
pub fn run(app: &AppHandle, plan: Plan) -> Result<CommandOutcome, ApiError> {
    let ws = app.state::<Workspace>();
    let stores = ProjectStores::default_paths();
    match plan {
        Plan::Projects { forget: None } => Ok(projects_table(&stores, now_ms())),
        Plan::Projects { forget: Some(p) } => forget(&stores, &p),
        Plan::Project(None) => Ok(project_table(&ws, &stores, now_ms())),
        Plan::Project(Some(t)) => {
            let out = switch_project(&ws, &stores, &t, now_ms())?;
            if let Some(persister) = app.try_state::<Persister>() {
                persister.touch();
            }
            Ok(out)
        }
        Plan::Destroy => Ok(ask_destroy(&ws)),
        other => Err(ApiError::internal(format!(
            "not a projects command: {other:?}"
        ))),
    }
}

#[cfg(test)]
#[path = "projects_cmd_tests.rs"]
mod tests;
