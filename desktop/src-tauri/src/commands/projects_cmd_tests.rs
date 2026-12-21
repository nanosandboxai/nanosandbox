//! Tests for [`super`]: project stores in temp dirs (never the real HOME),
//! `/destroy` with a recording killer and clones under a temp dir.

use std::cell::RefCell;
use std::path::Path;

use super::*;
use crate::acting::{tests::App, ShownKiller};
use crate::agents::SandboxKiller;
use crate::dto::SandboxRowState;
use crate::store::NewPane;

fn stores(dir: &Path) -> ProjectStores {
    ProjectStores {
        registry: dir.join("projects.json"),
        recent: dir.join("desktop").join("recent.json"),
    }
}

fn git(dir: &Path, args: &[&str]) {
    let out = std::process::Command::new("git")
        .args(args)
        .current_dir(dir)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_AUTHOR_NAME", "t")
        .env("GIT_AUTHOR_EMAIL", "t@t")
        .env("GIT_COMMITTER_NAME", "t")
        .env("GIT_COMMITTER_EMAIL", "t@t")
        .output()
        .unwrap();
    assert!(out.status.success(), "git {args:?}: {out:?}");
}

/// Records kills; fails for the names in `fail`.
struct FakeKiller {
    killed: RefCell<Vec<String>>,
    fail: Vec<&'static str>,
}

impl SandboxKiller for FakeKiller {
    fn wait_down(&self, _: &str, _: std::time::Duration) -> bool {
        true
    }
    fn kill(&self, sandbox: &str) -> Result<(), ApiError> {
        self.killed.borrow_mut().push(sandbox.to_string());
        if self.fail.contains(&sandbox) {
            Err(ApiError::internal("helper said no"))
        } else {
            Ok(())
        }
    }
}

#[test]
fn projects_list_both_stores_most_recent_first() {
    let dir = tempfile::tempdir().unwrap();
    let st = stores(dir.path());
    let a = dir.path().join("a");
    let b = dir.path().join("b");
    std::fs::create_dir_all(&a).unwrap();
    std::fs::create_dir_all(&b).unwrap();
    let mut reg = ProjectRegistry::load_at(st.registry.clone());
    let a_key = reg.register(&a);
    // `b` only in recent.json, used later than `a`; `a` also recent (older).
    crate::recent::record(&st.recent, &a_key, 1).unwrap();
    let b_path = b.display().to_string();
    crate::recent::record(&st.recent, &b_path, u64::MAX / 2).unwrap();
    let items = list_projects(&st);
    let paths: Vec<&str> = items.iter().map(|i| i.path.as_str()).collect();
    assert_eq!(
        paths,
        vec![
            b_path.as_str(),
            nanosb_platform::path::simplify(std::path::Path::new(&a_key))
                .to_str()
                .unwrap()
        ],
        "deduplicated, MRU first"
    );
    assert_eq!(items[1].name, "a");

    let CommandOutcome::Table { rows, columns, .. } = projects_table(&st, u64::MAX / 2 + 90_000)
    else {
        panic!("table")
    };
    assert_eq!(columns, vec!["#", "Project", "Path", "Last used"]);
    assert_eq!(
        rows[0],
        vec!["1".to_string(), "b".into(), b_path.clone(), "1m ago".into()]
    );

    assert_eq!(ago(10_000, 5_000), "5s ago");
    assert_eq!(ago(2 * 3_600_000, 0), "—");
    assert_eq!(ago(3 * 86_400_000, 1), "2d ago");
}

#[test]
fn forget_removes_a_project_from_both_stores() {
    let dir = tempfile::tempdir().unwrap();
    let st = stores(dir.path());
    let a = dir.path().join("a");
    std::fs::create_dir_all(&a).unwrap();
    let key = ProjectRegistry::load_at(st.registry.clone()).register(&a);
    crate::recent::record(&st.recent, &key, 5).unwrap();
    let out = forget(&st, &key).unwrap();
    assert_eq!(
        out,
        CommandOutcome::ProjectsChanged {
            text: format!("Forgot project '{key}'.")
        }
    );
    assert!(list_projects(&st).is_empty());
    assert_eq!(
        forget(&st, &key).unwrap(),
        message(format!("Project '{key}' was not in the registry."))
    );
}

#[test]
fn project_switch_resolves_numbers_and_paths() {
    let dir = tempfile::tempdir().unwrap();
    let st = stores(dir.path());
    let a = dir.path().join("a");
    std::fs::create_dir_all(&a).unwrap();
    let ws = Workspace::default();

    // An absolute directory: registered, recent, selected.
    let out = switch_project(&ws, &st, a.to_str().unwrap(), 42).unwrap();
    let key = nanosb_platform::path::simplify(&a.canonicalize().unwrap())
        .display()
        .to_string();
    assert_eq!(
        out,
        CommandOutcome::ProjectsChanged {
            text: format!("Active project: a ({key})")
        }
    );
    assert_eq!(ws.selected_project().as_deref(), Some(key.as_str()));
    assert_eq!(list_projects(&st).len(), 1);
    assert_eq!(crate::recent::read(&st.recent)[0].path, key);

    // By number (1-based, as /projects lists them).
    ws.select_project(None);
    switch_project(&ws, &st, "1", 43).unwrap();
    assert_eq!(ws.selected_project().as_deref(), Some(key.as_str()));
    assert_eq!(
        resolve_project(&st, "0").unwrap_err().code,
        ApiErrorCode::NotFound
    );
    assert_eq!(
        resolve_project(&st, "7").unwrap_err().code,
        ApiErrorCode::NotFound
    );
    assert_eq!(
        resolve_project(&st, "rel/dir").unwrap_err().code,
        ApiErrorCode::Conflict
    );
    let gone = dir.path().join("gone");
    assert_eq!(
        resolve_project(&st, gone.to_str().unwrap())
            .unwrap_err()
            .message,
        format!("Not a directory: {}", gone.display())
    );

    let CommandOutcome::Table { title, rows, .. } = project_table(&ws, &st, 50) else {
        panic!("table")
    };
    assert_eq!(title, format!("Active project: {key}"));
    assert_eq!(rows.len(), 1);
}

/// A workspace with a created pane that has a clone, a created pane
/// without one, and an attached pane. Returns `(tmp, ws, [ids], clone)`.
fn destroy_fixture() -> (tempfile::TempDir, Workspace, [u32; 3], std::path::PathBuf) {
    let tmp = tempfile::tempdir().unwrap();
    let src = tmp.path().join("src");
    std::fs::create_dir(&src).unwrap();
    git(&src, &["init", "-q", "-b", "main"]);
    std::fs::write(src.join("README"), "hi").unwrap();
    git(&src, &["add", "README"]);
    git(&src, &["commit", "-q", "-m", "init"]);
    let mut pm = sandbox::ProjectMount::detect(&src).unwrap();
    let clone = pm
        .setup_in(
            &tmp.path().join("clones"),
            "destroy1",
            &sandbox::BranchStrategy::Auto,
        )
        .unwrap();
    let ws = Workspace::default();
    let pane = |sandbox: &str| NewPane {
        sandbox: sandbox.into(),
        agent: Some("claude".into()),
        ..NewPane::default()
    };
    let with_clone = ws.add_creating(pane("sb-clone"), "Starting");
    ws.set_project(with_clone, Some(pm)).ok().unwrap();
    // No sandbox dirs here: /destroy needs only the pane flag.
    let sandboxes = tmp.path().join("sandboxes");
    ws.mark_created(with_clone, &sandboxes);
    let plain = ws.add_creating(pane("sb-plain"), "Starting");
    ws.mark_created(plain, &sandboxes);
    let attached = ws.add(pane("someone-elses"), None);
    (tmp, ws, [with_clone, plain, attached], clone)
}

#[test]
fn destroy_asks_listing_only_desktop_created_agents() {
    let (_tmp, ws, [with_clone, plain, _attached], clone) = destroy_fixture();
    let CommandOutcome::Confirm {
        action,
        items,
        body,
        confirm,
        title,
    } = ask_destroy(&ws)
    else {
        panic!("confirm")
    };
    assert_eq!(
        action,
        ConfirmAction::Destroy {
            pane_ids: vec![with_clone, plain]
        }
    );
    assert_eq!(title, "Destroy 2 agents?");
    assert_eq!(confirm, "Destroy");
    assert!(items[0].contains(&clone.display().to_string()), "{items:?}");
    assert!(items[1].ends_with("no project clone"), "{items:?}");
    assert!(
        body.contains("someone-elses"),
        "kept panes are named: {body}"
    );

    // Only attached panes: nothing to destroy.
    let only_attached = Workspace::default();
    only_attached.add(NewPane::default(), None);
    assert!(matches!(
        ask_destroy(&only_attached),
        CommandOutcome::Message { .. }
    ));
}

#[test]
fn destroy_kills_created_panes_and_reports_each() {
    let (_tmp, ws, [with_clone, plain, attached], clone) = destroy_fixture();
    let killer = FakeKiller {
        killed: RefCell::new(Vec::new()),
        fail: vec!["sb-plain"],
    };
    let mut removed = Vec::new();
    // `attached` is passed too (e.g. a forged action): it must be kept.
    let out = destroy_with(
        &ws,
        &[with_clone, plain, attached, 99],
        |id| ws.kill_pane(id, &killer),
        |id| removed.push(id),
    );
    assert_eq!(*killer.killed.borrow(), vec!["sb-clone", "sb-plain"]);
    assert_eq!(removed, vec![with_clone]);
    assert!(!clone.exists(), "the clone was torn down");
    assert!(!ws.has_pane(with_clone));
    assert!(ws.has_pane(plain), "a failed kill keeps the pane");
    assert!(ws.has_pane(attached), "attached panes are never destroyed");
    let CommandOutcome::Table { title, rows, .. } = out else {
        panic!("table")
    };
    assert_eq!(title, "Destroy finished with 1 failure(s)");
    assert!(
        rows[0][2].starts_with("Killed 'sb-clone'. Work was committed"),
        "{rows:?}"
    );
    assert!(
        rows[1][2].starts_with("Kill failed: helper said no"),
        "{rows:?}"
    );
    assert_eq!(rows[2][2], "kept: not created here");
    assert_eq!(
        rows[3],
        vec!["pane 99".to_string(), "—".into(), "already gone".into()]
    );
}

#[test]
fn created_flag_survives_a_relaunch() {
    let (_tmp, ws, [with_clone, _plain, attached], _clone) = destroy_fixture();
    let again = Workspace::from_persisted(ws.persisted());
    assert!(again.is_created(with_clone));
    assert!(!again.is_created(attached));
    // A file from before the flag reads as not created (kept by /destroy).
    let old: crate::persist::PersistedPane =
        serde_json::from_str(r#"{"id":1,"sandbox":"s"}"#).unwrap();
    assert!(!old.created);
}

/// A kill that checks what the row says while it runs.
struct Watched<'a>(&'a App, Result<(), ApiError>);

impl SandboxKiller for Watched<'_> {
    fn wait_down(&self, _: &str, _: std::time::Duration) -> bool {
        true
    }
    fn kill(&self, _: &str) -> Result<(), ApiError> {
        assert_eq!(self.0.shown(), Some(SandboxRowState::Stopping));
        assert_eq!(self.0.marked(), 0);
        self.1.clone()
    }
}

/// `/destroy` as the app runs it, on a running and on a stopped sandbox:
/// both lose their pane and clone, the row says Stopping meanwhile (nothing
/// may start it while its work is saved), and the stop is recorded as soon
/// as the kill was taken, with the clone still there.
#[test]
fn destroy_takes_a_running_and_a_stopped_sandbox() {
    for state in [SandboxRowState::Running, SandboxRowState::Stopped] {
        let (_tmp, ws, [id, _, _], clone) = destroy_fixture();
        let app = App::named("sb-clone", state);
        let saved_later = clone.clone();
        app.on_mark(move || assert!(saved_later.exists(), "recorded after the save"));
        let killer = Watched(&app, Ok(()));
        let shown = ShownKiller {
            host: &app,
            killer: &killer,
        };
        let out = destroy_with(&ws, &[id], |id| shown.kill_pane(&ws, id), |_| {});
        let CommandOutcome::Table { title, .. } = out else {
            panic!("table")
        };
        assert_eq!(title, "Destroyed 1 agent(s)", "{state:?}");
        assert!(!ws.has_pane(id) && !clone.exists(), "{state:?}");
        // One that had stopped by itself is not recorded as stopped by the app.
        let ran = state == SandboxRowState::Running;
        assert_eq!(app.marked(), u32::from(ran), "{state:?}");
    }
    // Refused: everything stays, nothing is recorded.
    let (_tmp, ws, [id, _, _], clone) = destroy_fixture();
    let app = App::named("sb-clone", SandboxRowState::Running);
    let killer = Watched(&app, Err(ApiError::internal("no")));
    let shown = ShownKiller {
        host: &app,
        killer: &killer,
    };
    destroy_with(&ws, &[id], |id| shown.kill_pane(&ws, id), |_| {});
    assert!(ws.has_pane(id) && ws.has_clone(id) && clone.exists());
    assert_eq!(app.shown(), Some(SandboxRowState::Running));
    assert_eq!(app.marked(), 0);
}
