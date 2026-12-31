//! `/gc [--dry-run]` on the desktop: reclaim the state directories of
//! stopped sandboxes **the desktop app itself created** (New agent, `/add`,
//! import) — never a sandbox another front end (CLI, TUI, cloud) made, even
//! a stopped one. `nanosb gc` remains the host-wide cleanup.
//!
//! The candidates are the shared scan's ([`nanosb_host::disk::gc_scan_at`],
//! fail-safe liveness: only dirs proven stopped) filtered to the workspace's
//! created set ([`Workspace::created_sandboxes`]) **whose creation
//! fingerprint still matches** ([`CreationFingerprint`]): a sandbox that
//! merely reuses a created name is never the desktop's. Every scan first
//! forgets created names whose dir is absent. The real run asks first,
//! listing every sandbox, dir and pane; the confirmed run scans again and
//! removes only names still created here, still matching, still proven
//! stopped, and with no pane the confirm did not name.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use nanosb_host::disk;
use tauri::{AppHandle, Manager};

use super::workspace::{emit, message, pane_label, CommandOutcome, ConfirmAction, Workspace};
use crate::error::ApiError;
use crate::persist::CreationFingerprint;

/// What the desktop's `/gc` may remove under a state root.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct GcCandidates {
    /// Proven-stopped `<root>/sandboxes/<name>` dirs the desktop created
    /// (name in the created set and fingerprint matching). Sorted.
    pub mine: Vec<PathBuf>,
    /// Proven-stopped sandbox dirs the desktop did not create, or whose
    /// fingerprint does not match (left alone).
    pub others: usize,
    /// What gc says of stopped sandboxes kept for their work, if any.
    pub kept: Option<String>,
    /// Clone trees under `<root>/clones` (never removed by `/gc`).
    pub clone_trees: usize,
}

/// The dir's sandbox name (its last component).
fn name_of(dir: &Path) -> String {
    dir.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default()
}

/// Whether `dir` is the very sandbox dir the desktop created as its name:
/// every fingerprint field still matches (unreadable ⇒ not).
fn is_ours(dir: &Path, created: &BTreeMap<String, CreationFingerprint>) -> bool {
    created
        .get(&name_of(dir))
        .is_some_and(|fp| CreationFingerprint::of(dir).as_ref() == Some(fp))
}

/// Split the shared scan under `root` (as of `now`) into the desktop's own
/// stopped sandboxes and the count of everyone else's.
pub fn candidates(
    root: &Path,
    created: &BTreeMap<String, CreationFingerprint>,
    now: SystemTime,
) -> GcCandidates {
    let scan = disk::gc_scan_at(root, now);
    let (mine, theirs): (Vec<PathBuf>, Vec<PathBuf>) = scan
        .dead_dirs
        .into_iter()
        .partition(|d| is_ours(d, created));
    GcCandidates {
        mine,
        others: theirs.len(),
        kept: disk::kept_line(&scan.kept),
        clone_trees: scan.clone_trees,
    }
}

/// What every `/gc` output says of the sandboxes it leaves alone.
pub fn alone(c: &GcCandidates) -> String {
    match &c.kept {
        Some(kept) => format!("{} {kept}", others_line(c.others)),
        None => others_line(c.others),
    }
}

/// The line every `/gc` output carries about sandboxes it leaves alone.
pub fn others_line(others: usize) -> String {
    format!(
        "{others} other stopped sandboxes not created by this app are left alone (use `nanosb gc`)."
    )
}

/// `/gc --dry-run`: what the real run would remove (nothing is removed).
pub fn dry_run(
    root: &Path,
    created: &BTreeMap<String, CreationFingerprint>,
    now: SystemTime,
) -> CommandOutcome {
    let c = candidates(root, created, now);
    CommandOutcome::Table {
        title: "gc dry run".into(),
        columns: vec!["Sandbox".into(), "Directory".into(), "Size".into()],
        rows: c
            .mine
            .iter()
            .map(|d| {
                vec![
                    name_of(d),
                    d.display().to_string(),
                    disk::human_size(disk::dir_size(d)),
                ]
            })
            .collect(),
        note: Some(format!(
            "{} stopped sandbox(es) created by this app would be removed.\n{}\n{}\nNothing was removed.",
            c.mine.len(),
            alone(&c),
            clones_line(c.clone_trees),
        )),
    }
}

/// `/gc` never touches clone trees.
fn clones_line(clone_trees: usize) -> String {
    format!(
        "{clone_trees} clone tree(s) present; /gc never removes clones (`nanosb gc` reclaims unreferenced ones)."
    )
}

/// The panes open on `sandbox`, as labels.
fn panes_on(ws: &Workspace, sandbox: &str) -> Vec<(u32, String)> {
    ws.panes()
        .into_iter()
        .filter(|p| p.sandbox == sandbox)
        .map(|p| (p.id, pane_label(ws, p.id)))
        .collect()
}

/// `/gc`: what it would remove, behind a confirm (or why nothing).
pub fn ask(ws: &Workspace, root: &Path, now: SystemTime) -> CommandOutcome {
    ws.prune_absent_created(&root.join("sandboxes"));
    let c = candidates(root, &ws.created_sandboxes(), now);
    if c.mine.is_empty() {
        return message(format!(
            "Nothing to collect: no stopped sandbox created by this app.\n{}",
            alone(&c)
        ));
    }
    let names: Vec<String> = c.mine.iter().map(|d| name_of(d)).collect();
    let pane_ids: Vec<u32> = names
        .iter()
        .flat_map(|n| panes_on(ws, n))
        .map(|(id, _)| id)
        .collect();
    let items = c
        .mine
        .iter()
        .map(|d| {
            let name = name_of(d);
            let mut item = format!(
                "{name} · {} · {}",
                d.display(),
                disk::human_size(disk::dir_size(d))
            );
            for (_, label) in panes_on(ws, &name) {
                item.push_str(&format!(" · closes pane {label}"));
            }
            item
        })
        .collect();
    let n = names.len();
    CommandOutcome::Confirm {
        action: ConfirmAction::Gc {
            sandboxes: names,
            pane_ids,
        },
        title: format!(
            "Remove {n} stopped sandbox{}?",
            if n == 1 { "" } else { "es" }
        ),
        body: format!(
            "Each stopped sandbox below was created by this app; its state directory (logs and saved spec) is deleted, so it cannot be restarted. Each is checked again just before removal and kept if it is no longer proven stopped. A pane still open on one closes and its project clone is torn down (work committed and fetched back first). {}",
            alone(&c)
        ),
        items,
        confirm: "Remove".into(),
    }
}

/// Run a confirmed `/gc` on `names`: each name still created by the desktop
/// (fingerprint matching) and still proven stopped (scanned again, as of
/// `now`) has its dir removed; every name gets a result row. A sandbox with
/// a pane the confirm did not name (`pane_ids`: opened since) is kept. A
/// named pane still open on a removed sandbox is dropped
/// (`on_pane_dropped`) and its project clone torn down, like a pane whose
/// sandbox vanished.
pub fn run_confirmed(
    ws: &Workspace,
    root: &Path,
    names: &[String],
    pane_ids: &[u32],
    now: SystemTime,
    mut on_pane_dropped: impl FnMut(u32),
) -> CommandOutcome {
    // Scanned again: liveness may have changed since the confirm.
    ws.prune_absent_created(&root.join("sandboxes"));
    let c = candidates(root, &ws.created_sandboxes(), now);
    let mut rows = Vec::new();
    let mut removed = 0;
    let mut failed = 0;
    let mut seen = BTreeSet::new();
    for name in names {
        if !seen.insert(name) {
            continue; // listed twice: handled once
        }
        // Only a name the scan itself produced (a direct child of
        // `<root>/sandboxes`) and the desktop created is ever removed.
        let Some(dir) = c.mine.iter().find(|d| name_of(d) == *name) else {
            let created = ws.created_sandboxes().contains_key(name);
            let why = if created {
                "Kept: no longer proven stopped or no longer the sandbox this app created (or already gone)."
            } else {
                "Kept: not created by this app."
            };
            rows.push(vec![name.clone(), "—".into(), why.into()]);
            continue;
        };
        // A pane opened on it since the confirm would close unannounced.
        let panes = panes_on(ws, name);
        if panes.iter().any(|(id, _)| !pane_ids.contains(id)) {
            rows.push(vec![
                name.clone(),
                dir.display().to_string(),
                "Kept: opened in a pane after confirm.".into(),
            ]);
            continue;
        }
        if let Some((_, Err(e))) = disk::gc_remove(root, std::slice::from_ref(dir)).pop() {
            failed += 1;
            rows.push(vec![
                name.clone(),
                dir.display().to_string(),
                format!("Remove failed: {e}."),
            ]);
            continue;
        }
        removed += 1;
        ws.forget_created_sandbox(name);
        let mut result = "Removed.".to_string();
        for (id, label) in panes {
            let mount = ws.drop_pane(id);
            on_pane_dropped(id);
            result.push_str(&format!(" Closed pane {label}"));
            if let Some(mount) = mount {
                let saved = crate::reconcile::DroppedClone {
                    sandbox: name.clone(),
                    clone: crate::persist::PersistedClone::from_mount(&mount, None),
                };
                let report = crate::reconcile::teardown_dropped(
                    std::slice::from_ref(&saved),
                    &ws.referenced_clones(),
                    &root.join("sandboxes"),
                    &crate::reconcile::tui_session_clones,
                );
                match report.failed.first() {
                    Some((clone, why)) => {
                        failed += 1;
                        result.push_str(&format!(
                            "; its clone {} was left in place: {why}",
                            clone.display()
                        ));
                    }
                    None => {
                        for clone in &report.torn_down {
                            result.push_str(&format!(
                                "; work fetched back, clone {} removed",
                                clone.display()
                            ));
                        }
                    }
                }
            }
            result.push('.');
        }
        rows.push(vec![name.clone(), dir.display().to_string(), result]);
    }
    CommandOutcome::Table {
        title: if failed == 0 {
            format!("gc: removed {removed} stopped sandbox(es)")
        } else {
            format!("gc finished with {failed} failure(s)")
        },
        columns: vec!["Sandbox".into(), "Directory".into(), "Result".into()],
        rows,
        note: Some(alone(&c)),
    }
}

/// Run `/gc [--dry-run]` from the palette.
pub fn run(app: &AppHandle, dry_run_only: bool) -> Result<CommandOutcome, ApiError> {
    let ws = app.state::<Workspace>();
    let root = nanosb_host::supervisor::nanosb_home();
    let now = SystemTime::now();
    ws.prune_absent_created(&root.join("sandboxes"));
    Ok(if dry_run_only {
        dry_run(&root, &ws.created_sandboxes(), now)
    } else {
        ask(&ws, &root, now)
    })
}

/// `command_confirm` for `/gc`.
pub fn confirm(
    app: &AppHandle,
    names: &[String],
    pane_ids: &[u32],
) -> Result<CommandOutcome, ApiError> {
    let ws = app.state::<Workspace>();
    let ptys = app.state::<super::pty::PtyPanes>();
    let out = run_confirmed(
        &ws,
        &nanosb_host::supervisor::nanosb_home(),
        names,
        pane_ids,
        SystemTime::now(),
        |id| {
            ptys.close(id);
        },
    );
    for name in names {
        if !nanosb_host::supervisor::sandbox_dir(name).exists() {
            super::env::forget_sandbox_env(app, name);
        }
    }
    // The created set (and maybe panes) changed: broadcast and save.
    emit(app);
    app.state::<crate::watchers::Watchers>().nudge();
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agents::SandboxKiller;
    use crate::store::{NewPane, PaneMode};

    /// `/kill` succeeds (the sandbox only stops; its dir stays).
    struct StopKiller;

    impl SandboxKiller for StopKiller {
        fn wait_down(&self, _: &str, _: std::time::Duration) -> bool {
            true
        }
        fn kill(&self, _: &str) -> Result<(), ApiError> {
            Ok(())
        }
    }

    fn stopped(started_at: &str) -> String {
        format!(
            r#"{{"sandbox_name":"s","state":"stopped","pid":null,"exit_code":0,"started_at":"{started_at}","config_hash":"","supervisor_pid":null}}"#
        )
    }

    /// `<root>/sandboxes/<name>`, stopped (a terminal `state.json`) or with
    /// no `state.json` at all.
    fn sandbox(root: &Path, name: &str, is_stopped: bool) -> PathBuf {
        let dir = root.join("sandboxes").join(name);
        std::fs::create_dir_all(&dir).unwrap();
        if is_stopped {
            std::fs::write(dir.join("state.json"), stopped("t0")).unwrap();
        }
        dir
    }

    fn new_pane(sandbox: &str) -> NewPane {
        NewPane {
            project_id: None,
            folders: Vec::new(),
            sandbox: sandbox.into(),
            agent: Some("claude".into()),
            display_name: None,
            model: None,
            project: None,
            branch: None,
            folder: false,
            mode: PaneMode::Interactive,
        }
    }

    /// A workspace that created `names` under `root` (each through a pane
    /// marked created at its success point, which fingerprints its dir, then
    /// `/kill`ed so only the name remains) and has an attached pane on
    /// `attached`.
    fn workspace(root: &Path, names: &[&str], attached: &str) -> Workspace {
        let ws = Workspace::default();
        for n in names {
            let id = ws.add(new_pane(n), None);
            ws.mark_created(id, &root.join("sandboxes"));
            ws.kill_pane(id, &StopKiller).unwrap();
        }
        ws.add(new_pane(attached), None);
        ws
    }

    fn confirm_of(out: CommandOutcome) -> (Vec<String>, Vec<u32>) {
        match out {
            CommandOutcome::Confirm {
                action:
                    ConfirmAction::Gc {
                        sandboxes,
                        pane_ids,
                    },
                ..
            } => (sandboxes, pane_ids),
            other => panic!("not a gc confirm: {other:?}"),
        }
    }

    #[test]
    fn gc_lists_only_created_sandboxes() {
        let root = tempfile::tempdir().unwrap();
        let root = root.path();
        let mine = sandbox(root, "claude-mine0001", true);
        let starting = sandbox(root, "claude-mine0002", false);
        let foreign = sandbox(root, "cli-made", true);
        let attached = sandbox(root, "attached-one", true);
        std::fs::create_dir_all(root.join("clones/c")).unwrap();
        let ws = workspace(
            root,
            &["claude-mine0001", "claude-mine0002"],
            "attached-one",
        );
        let now = SystemTime::now();

        let c = candidates(root, &ws.created_sandboxes(), now);
        assert_eq!(c.mine, vec![mine.clone()]);
        assert_eq!(c.others, 2, "cli-made and the attached sandbox");
        assert_eq!(c.clone_trees, 1);

        let CommandOutcome::Table {
            title,
            columns,
            rows,
            note,
        } = dry_run(root, &ws.created_sandboxes(), now)
        else {
            panic!("table")
        };
        assert_eq!(title, "gc dry run");
        assert_eq!(columns, vec!["Sandbox", "Directory", "Size"]);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0][0], "claude-mine0001");
        assert_eq!(rows[0][1], mine.display().to_string());
        let note = note.unwrap();
        assert!(
            note.contains(
                "2 other stopped sandboxes not created by this app are left alone (use `nanosb gc`)."
            ),
            "{note}"
        );
        assert!(note.contains("Nothing was removed."), "{note}");
        for d in [&mine, &starting, &foreign, &attached] {
            assert!(d.is_dir(), "a dry run removes nothing");
        }

        // The real run asks first, listing exactly the same sandbox + dir.
        let out = ask(&ws, root, now);
        let CommandOutcome::Confirm {
            items,
            body,
            confirm,
            ..
        } = out.clone()
        else {
            panic!("confirm")
        };
        assert_eq!(
            confirm_of(out),
            (vec!["claude-mine0001".to_string()], vec![])
        );
        assert_eq!(items.len(), 1);
        assert!(items[0].starts_with("claude-mine0001 · "), "{}", items[0]);
        assert!(items[0].contains(&mine.display().to_string()));
        assert!(body.contains("2 other stopped sandboxes"), "{body}");
        assert_eq!(confirm, "Remove");
        assert!(mine.is_dir(), "asking removes nothing");

        // Nothing of the desktop's stopped: a message, still naming the rest.
        let empty = workspace(root, &[], "x");
        let CommandOutcome::Message { text } = ask(&empty, root, now) else {
            panic!("message")
        };
        assert!(text.starts_with("Nothing to collect"), "{text}");
        assert!(text.contains("3 other stopped sandboxes"), "{text}");
    }

    /// A created sandbox removed behind the app's back (`nanosb gc`, the
    /// TUI) and re-made under the same name by someone else is not the
    /// app's: never listed, never removed.
    #[test]
    fn reused_name_is_not_collected() {
        let root = tempfile::tempdir().unwrap();
        let root = root.path();
        let dir = sandbox(root, "my-agent", true);
        let ws = workspace(root, &["my-agent"], "x");
        let before = ws.created_sandboxes()["my-agent"].clone();
        let now = SystemTime::now();
        assert_eq!(
            candidates(root, &ws.created_sandboxes(), now).mine,
            vec![dir.clone()]
        );

        // `nanosb gc` removed it; the CLI later made a same-named sandbox,
        // which stopped too.
        std::fs::remove_dir_all(&dir).unwrap();
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("state.json"), stopped("t1")).unwrap();
        assert_ne!(CreationFingerprint::of(&dir), Some(before));

        let c = candidates(root, &ws.created_sandboxes(), now);
        assert!(c.mine.is_empty(), "{c:?}");
        assert_eq!(c.others, 1);
        assert!(matches!(
            ask(&ws, root, now),
            CommandOutcome::Message { .. }
        ));
        let CommandOutcome::Table { rows, .. } =
            run_confirmed(&ws, root, &["my-agent".to_string()], &[], now, |_| {})
        else {
            panic!("table")
        };
        assert!(rows[0][2].starts_with("Kept:"), "{rows:?}");
        assert!(dir.is_dir(), "the foreign sandbox is untouched");

        // Same inode and birth, restarted supervisor (new started_at): not
        // provably the same run either.
        let dir2 = sandbox(root, "restarted", true);
        let ws2 = workspace(root, &["restarted"], "x");
        std::fs::write(dir2.join("state.json"), stopped("t9")).unwrap();
        assert!(candidates(root, &ws2.created_sandboxes(), now)
            .mine
            .is_empty());
    }

    /// A created name whose dir is gone leaves the set on the next scan.
    #[test]
    fn absent_dir_prunes_name() {
        let root = tempfile::tempdir().unwrap();
        let root = root.path();
        let dir = sandbox(root, "gone-agent", true);
        sandbox(root, "kept-agent", true);
        let ws = workspace(root, &["gone-agent", "kept-agent"], "x");
        assert_eq!(ws.created_sandboxes().len(), 2);
        std::fs::remove_dir_all(&dir).unwrap();
        let _ = ask(&ws, root, SystemTime::now());
        let names: Vec<String> = ws.created_sandboxes().into_keys().collect();
        assert_eq!(names, vec!["kept-agent".to_string()]);
        assert_eq!(
            ws.persisted()
                .created_sandboxes
                .iter()
                .map(|c| c.name.as_str())
                .collect::<Vec<_>>(),
            vec!["kept-agent"]
        );
        // A name the app cannot fingerprint (no state.json) is never added.
        sandbox(root, "half-written", false);
        let ws = workspace(root, &["half-written"], "x");
        assert!(ws.created_sandboxes().is_empty());
    }

    #[test]
    fn gc_real_run_removes_only_confirmed() {
        let root = tempfile::tempdir().unwrap();
        let root = root.path();
        let a = sandbox(root, "claude-aaaa0001", true);
        let b = sandbox(root, "claude-bbbb0002", true);
        let restarted = sandbox(root, "claude-cccc0003", true);
        let foreign = sandbox(root, "cli-made", true);
        let ws = workspace(
            root,
            &["claude-aaaa0001", "claude-bbbb0002", "claude-cccc0003"],
            "cli-made",
        );
        // `a` still has a (hidden, exited) pane open, which the confirm names.
        let a_pane = ws.add(new_pane("claude-aaaa0001"), None);
        let now = SystemTime::now();
        let (_, confirmed_panes) = confirm_of(ask(&ws, root, now));
        assert_eq!(confirmed_panes, vec![a_pane]);

        // Between the confirm and the run, `c` came back to life.
        std::fs::remove_file(restarted.join("state.json")).unwrap();

        let mut dropped = Vec::new();
        let names = [
            "claude-aaaa0001",
            "claude-cccc0003",
            "cli-made",
            "../escape",
            "claude-gone0004",
            "claude-aaaa0001",
        ]
        .map(String::from);
        let CommandOutcome::Table { rows, .. } =
            run_confirmed(&ws, root, &names, &confirmed_panes, now, |id| {
                dropped.push(id)
            })
        else {
            panic!("table")
        };
        let result = |name: &str| {
            rows.iter()
                .find(|r| r[0] == name)
                .map(|r| r[2].clone())
                .unwrap_or_else(|| panic!("no row for {name}: {rows:?}"))
        };
        assert!(result("claude-aaaa0001").starts_with("Removed"));
        assert!(result("claude-cccc0003").starts_with("Kept: no longer proven stopped"));
        assert!(result("cli-made").starts_with("Kept: not created by this app"));
        assert!(result("../escape").starts_with("Kept: not created by this app"));
        assert!(result("claude-gone0004").starts_with("Kept: not created by this app"));
        assert_eq!(rows.len(), names.len() - 1, "one row per confirmed name");

        assert!(
            !a.exists(),
            "the confirmed, stopped, created dir is removed"
        );
        assert!(b.is_dir(), "not confirmed: kept");
        assert!(restarted.is_dir(), "no longer proven stopped: kept");
        assert!(foreign.is_dir(), "not created here: kept");
        assert!(root.join("sandboxes").is_dir());

        assert_eq!(dropped, vec![a_pane], "the removed sandbox's pane closes");
        assert!(!ws.has_pane(a_pane));
        let created = ws.created_sandboxes();
        assert!(
            !created.contains_key("claude-aaaa0001"),
            "forgotten once gone"
        );
        assert!(created.contains_key("claude-bbbb0002"));
        assert!(created.contains_key("claude-cccc0003"));
        assert!(ws
            .persisted()
            .created_sandboxes
            .iter()
            .any(|c| c.name == "claude-bbbb0002"));
    }

    /// A pane opened on a sandbox after the confirm keeps that sandbox:
    /// the run never closes a pane the user was not told about.
    #[test]
    fn gc_keeps_sandbox_opened_in_a_pane_after_confirm() {
        let root = tempfile::tempdir().unwrap();
        let root = root.path();
        let dir = sandbox(root, "claude-late0001", true);
        let other = sandbox(root, "claude-free0002", true);
        let ws = workspace(root, &["claude-late0001", "claude-free0002"], "x");
        let now = SystemTime::now();
        let (names, pane_ids) = confirm_of(ask(&ws, root, now));
        assert!(pane_ids.is_empty());
        // Sandboxes → Open terminal on it, after the confirm was shown.
        let late = ws.add(new_pane("claude-late0001"), None);
        let mut dropped = Vec::new();
        let CommandOutcome::Table { rows, .. } =
            run_confirmed(&ws, root, &names, &pane_ids, now, |id| dropped.push(id))
        else {
            panic!("table")
        };
        let row = rows.iter().find(|r| r[0] == "claude-late0001").unwrap();
        assert_eq!(row[2], "Kept: opened in a pane after confirm.");
        assert!(dir.is_dir());
        assert!(ws.has_pane(late));
        assert!(dropped.is_empty());
        assert!(!other.exists(), "the other confirmed sandbox is removed");
    }
}
