//! Start a stopped pane's sandbox again (the pane's **Start**): the existing
//! restart path (the helper starts a stopped sandbox from its persisted
//! `deploy.json`, [`super::sandboxes::run_action`] `Restart`), with the
//! pane showing its start-up steps as they run (read from the new
//! supervisor's `state.json` boot phases), then Starting agent and
//! Attaching terminal. A start that fails marks its step and says why
//! (the supervisor's recorded failure), like a failed create.

use std::sync::mpsc;
use std::time::{Duration, Instant};

use nanosb_host::agent::{CreateProgress, CreateStep};
use nanosb_host::supervisor::{BootProgress, SandboxState, SupervisorState};
use tauri::{AppHandle, Manager};

use super::sandboxes::blocking;
use super::workspace::{emit, Workspace};
use crate::dto::SandboxAction;
use crate::error::{ApiError, ApiErrorCode};
use crate::resume::Conversation;
use crate::startup::{StartupProgress, ATTACH};
use crate::store::PaneMode;

/// How long a start may take before it is given up.
pub const START_TIMEOUT: Duration =
    Duration::from_secs(nanosb_host::deploy::SUPERVISOR_START_TIMEOUT_SECS);

/// What [`run_start`] needs (seams for tests).
pub struct StartEnv<'a> {
    pub ws: &'a Workspace,
    /// Broadcast the workspace after a change.
    pub notify: &'a (dyn Fn() + Sync),
    /// Epoch ms now.
    pub clock: &'a (dyn Fn() -> u64 + Sync),
    /// The sandbox's `state.json`.
    pub state: &'a (dyn Fn() -> Option<SupervisorState> + Sync),
    /// Wait for the guest exec channel (interactive panes).
    pub exec_ready: &'a (dyn Fn() -> anyhow::Result<()> + Sync),
    /// Whether the sandbox can still be started after a failed Start
    /// ([`crate::stopped::startable`]).
    pub startable: &'a (dyn Fn() -> bool + Sync),
    pub poll: Duration,
    pub timeout: Duration,
}

/// Drive pane `pane_id`'s start (already showing its steps,
/// [`Workspace::begin_start`]): run `request` (the restart, on its own
/// thread: the helper answers only once the sandbox runs, or the client
/// times out first) and walk the steps with the new supervisor's boot
/// phases until it runs, then wait for the agent and attach. `stale` is the
/// `started_at` of the state the stopped sandbox left (ignored until a new
/// supervisor writes its own). On failure the pane shows it and the
/// error is returned.
pub fn run_start(
    env: &StartEnv<'_>,
    pane_id: u32,
    mode: PaneMode,
    stale: Option<String>,
    request: Box<dyn FnOnce() -> Result<(), ApiError> + Send>,
) -> Result<(), ApiError> {
    let result = boot(env, pane_id, stale, request).and_then(|()| {
        if mode == PaneMode::Interactive {
            let now = (env.clock)();
            if env.ws.update_startup(pane_id, |sp| {
                sp.apply(&CreateProgress::step(CreateStep::WaitingExec), now)
            }) {
                (env.notify)();
            }
            (env.exec_ready)().map_err(|e| ApiError::internal(format!("{e:#}")))?;
        }
        Ok(())
    });
    match result {
        Ok(()) => {
            let now = (env.clock)();
            if env
                .ws
                .update_startup(pane_id, |sp| sp.advance(ATTACH, None, None, now))
            {
                (env.notify)();
            }
            Ok(())
        }
        Err(e) => {
            if env
                .ws
                .fail_start(pane_id, e.message.clone(), (env.startable)(), (env.clock)())
            {
                (env.notify)();
            }
            Err(e)
        }
    }
}

fn boot(
    env: &StartEnv<'_>,
    pane_id: u32,
    stale: Option<String>,
    request: Box<dyn FnOnce() -> Result<(), ApiError> + Send>,
) -> Result<(), ApiError> {
    let (tx, rx) = mpsc::channel();
    std::thread::Builder::new()
        .name(format!("pane-start-{pane_id}"))
        .spawn(move || {
            // The receiver may be gone (the start already ended).
            tx.send(request()).ok();
        })
        .map_err(|e| ApiError::internal(format!("spawn start: {e}")))?;
    let deadline = Instant::now() + env.timeout;
    let mut last: Option<BootProgress> = None;
    let mut answered: Option<Result<(), ApiError>> = None;
    loop {
        if answered.is_none() {
            answered = rx.try_recv().ok();
        }
        let fresh = (env.state)().filter(|s| stale.as_deref() != Some(s.started_at.as_str()));
        if let Some(s) = &fresh {
            if let Some(b) = s.boot.as_ref().filter(|b| last.as_ref() != Some(*b)) {
                let now = (env.clock)();
                if env
                    .ws
                    .update_startup(pane_id, |sp| sp.apply(&CreateProgress::from_boot(b), now))
                {
                    (env.notify)();
                }
                last = Some(b.clone());
            }
            if s.state == SandboxState::Running {
                return Ok(());
            }
            if let Some(why) = nanosb_host::deploy::start_ended(s) {
                return Err(ApiError::internal(why));
            }
        }
        // A refused request with no new supervisor: nothing started. (One
        // that timed out while the new supervisor boots is waited out.)
        if let Some(Err(e)) = &answered {
            if fresh.is_none() {
                return Err(e.clone());
            }
        }
        if Instant::now() >= deadline {
            return Err(ApiError::internal(
                "timed out waiting for the sandbox to start",
            ));
        }
        std::thread::sleep(env.poll);
    }
}

/// Start pane `id`'s stopped sandbox again (see the module doc). Returns at
/// once; the pane shows the steps and the outcome. Its agent continues its
/// last conversation ([`crate::resume`]) unless `fresh_conversation`
/// (*New conversation*) or `session_id` (a conversation chosen in the
/// pane's *Conversations*, checked before the start).
#[tauri::command]
pub async fn pane_start(
    app: AppHandle,
    id: u32,
    fresh_conversation: Option<bool>,
    session_id: Option<String>,
) -> Result<(), ApiError> {
    blocking(move || {
        let conv = start_conversation(fresh_conversation.unwrap_or(false), session_id)?;
        start(&app, id, conv)
    })
    .await
}

/// The conversation a Start asks for: a chosen id wins over a new one.
pub fn start_conversation(
    fresh: bool,
    session_id: Option<String>,
) -> Result<Conversation, ApiError> {
    match session_id {
        Some(sid) if !crate::sessions::valid_session_id(&sid) => Err(ApiError::new(
            ApiErrorCode::NotFound,
            "That conversation id is not valid.",
        )),
        Some(sid) => Ok(Conversation::Resume(sid)),
        None if fresh => Ok(Conversation::Fresh),
        None => Ok(Conversation::Continue),
    }
}

/// Refuse a Start on conversation `sid` that its pane can't open, with the
/// real cause: a headless pane, a pane command that can't be read, a pane
/// that can't resume by id, an id no longer saved, or a store that could
/// not be read (try again).
pub fn check_chosen(pane: &crate::store::Pane, sid: &str) -> Result<(), ApiError> {
    if pane.mode != PaneMode::Interactive {
        return Err(ApiError::new(
            ApiErrorCode::Conflict,
            "A headless pane runs no agent terminal, so it has no conversation to open.",
        ));
    }
    let dir = nanosb_client::sandbox_dir(&pane.sandbox);
    let cmd = super::pty::pane_command(&dir, pane.agent.as_deref())?;
    let agent = pane
        .agent
        .as_deref()
        .filter(|_| !super::pty::is_shell(&cmd))
        .ok_or_else(|| ApiError::new(ApiErrorCode::NotFound, crate::resume::CANT_RESUME))?;
    let clone = crate::resume::clone_dir(&dir);
    crate::resume::resume_by_id(agent, &cmd, sid, pane.folder, &dir, clone.as_deref())
        .map(|_| ())
        .map_err(|r| super::pty::refusal_error(r).0)
}

fn start(app: &AppHandle, id: u32, conv: Conversation) -> Result<(), ApiError> {
    let ws = app.state::<Workspace>();
    let pane = ws.snapshot().panes.into_iter().find(|p| p.id == id);
    let interactive = pane
        .as_ref()
        .is_some_and(|p| p.mode == PaneMode::Interactive);
    // A chosen conversation must still be saved before the sandbox starts.
    if let (Conversation::Resume(sid), Some(p)) = (&conv, &pane) {
        check_chosen(p, sid)?;
    }
    let now = super::agents::now_ms();
    let (sandbox, mode) = ws.begin_start(id, StartupProgress::for_start(interactive, now))?;
    // The old session (if any) is over; the terminal reopens on attach.
    let panes = app.state::<super::pty::PtyPanes>();
    panes.close(id);
    // Always set: Continue clears a request an earlier action left behind.
    panes.request(id, conv);
    emit(app);
    let dir = nanosb_host::supervisor::sandboxes_root().join(&sandbox);
    let stale = nanosb_host::supervisor::client::SupervisorClient::at(dir)
        .read_state()
        .map(|s| s.started_at);
    let req_app = app.clone();
    let req_sandbox = sandbox.clone();
    let request: Box<dyn FnOnce() -> Result<(), ApiError> + Send> = Box::new(move || {
        super::sandboxes::run_action(&req_app, &req_sandbox, SandboxAction::Restart)
    });
    spawn_run(app, id, sandbox, mode, stale, request)
}

/// Whether a pane opened now on a sandbox in `state` (`running`: its
/// supervisor answers) must follow its start ([`follow`]): it is still
/// booting, so its terminal can't open yet.
pub fn follows_start(state: Option<&SupervisorState>, running: bool) -> bool {
    running && state.is_some_and(|s| s.state == SandboxState::Starting)
}

/// Pane `id` was opened (Open terminal on the Sandboxes page or drawer) on
/// a sandbox that is still starting ([`follows_start`]): it shows the boot's
/// steps as a Start does and attaches once the sandbox runs; a start that
/// fails shows it stopped with its reason. Nothing is asked of the runtime:
/// the start is already under way. `false` when the pane can't follow it
/// ([`Workspace::begin_follow_start`]): it is left as it was.
pub fn follow(app: &AppHandle, id: u32) -> Result<bool, ApiError> {
    let ws = app.state::<Workspace>();
    let interactive = ws
        .snapshot()
        .panes
        .iter()
        .any(|p| p.id == id && p.mode == PaneMode::Interactive);
    let now = super::agents::now_ms();
    let Some((sandbox, mode)) =
        ws.begin_follow_start(id, StartupProgress::for_start(interactive, now))
    else {
        return Ok(false);
    };
    // A stopped pane's old session (if any) is over; the terminal opens on attach.
    app.state::<super::pty::PtyPanes>().close(id);
    spawn_run(app, id, sandbox, mode, None, Box::new(|| Ok(())))?;
    Ok(true)
}

/// Run [`run_start`] for pane `id` on its own thread, with the app's seams.
fn spawn_run(
    app: &AppHandle,
    id: u32,
    sandbox: String,
    mode: PaneMode,
    stale: Option<String>,
    request: Box<dyn FnOnce() -> Result<(), ApiError> + Send>,
) -> Result<(), ApiError> {
    let dir = nanosb_host::supervisor::sandboxes_root().join(&sandbox);
    let client = nanosb_host::supervisor::client::SupervisorClient::at(dir.clone());
    let app = app.clone();
    std::thread::Builder::new()
        .name(format!("pane-start-{id}"))
        .spawn(move || {
            let exec_name = sandbox.clone();
            let env = StartEnv {
                ws: &app.state::<Workspace>(),
                notify: &|| emit(&app),
                clock: &super::agents::now_ms,
                state: &|| client.read_state(),
                // `wait_for_exec_channel` only checks that `exec.sock` exists.
                // A stale socket left by the stopped sandbox can't pass for
                // the new one: this runs only after the new supervisor wrote
                // Running, which it does only once its own connect probe of
                // the exec channel succeeded, so the socket is the live one.
                exec_ready: &|| {
                    nanosb_host::deploy::wait_for_exec_channel(
                        &exec_name,
                        nanosb_host::deploy::SUPERVISOR_START_TIMEOUT_SECS,
                    )
                },
                startable: &|| crate::stopped::startable(&dir),
                poll: Duration::from_millis(150),
                timeout: START_TIMEOUT,
            };
            if let Err(e) = run_start(&env, id, mode, stale, request) {
                // A failed start drops the conversation asked for with it.
                app.state::<super::pty::PtyPanes>().clear_request(id);
                eprintln!("nanosb-desktop: could not start {sandbox}: {}", e.message);
            } else {
                for note in crate::new_agent::boot_notices(&sandbox) {
                    super::app::notify(&app, note);
                }
            }
        })
        .map_err(|e| ApiError::internal(format!("spawn start: {e}")))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::startup::StartupStepState;
    use crate::store::{NewPane, PaneStatus};
    use nanosb_host::supervisor::StartFailure;
    use std::sync::{Arc, Mutex};

    fn state(
        s: SandboxState,
        started_at: &str,
        boot: Option<&str>,
        failure: Option<&str>,
    ) -> SupervisorState {
        SupervisorState {
            sandbox_name: "box".into(),
            state: s,
            pid: None,
            exit_code: None,
            started_at: started_at.into(),
            config_hash: "h".into(),
            exited_at_ms: None,
            supervisor_pid: None,
            supervisor_created: None,
            boot: boot.map(|phase| BootProgress {
                phase: phase.into(),
                detail: None,
                phase_started_at: "t".into(),
                bytes_done: None,
                bytes_total: None,
            }),
            failure: failure.map(|r| StartFailure {
                phase: "guest".into(),
                reason: r.into(),
            }),
            workload_ended: false,
            notices: Vec::new(),
            exec_ready: false,
        }
    }

    fn stopped_pane(ws: &Workspace) -> u32 {
        let id = ws.add(NewPane::default(), None);
        ws.set_status(
            id,
            PaneStatus::Stopped {
                code: Some(1),
                failed: true,
                reason: None,
                startable: true,
            },
        );
        id
    }

    /// The states a fake supervisor writes, one per poll (the last repeats).
    fn script(states: Vec<Option<SupervisorState>>) -> impl Fn() -> Option<SupervisorState> + Sync {
        let at = Mutex::new(0usize);
        move || {
            let mut i = at.lock().unwrap();
            let s = states[(*i).min(states.len() - 1)].clone();
            *i += 1;
            s
        }
    }

    fn env<'a>(
        ws: &'a Workspace,
        state: &'a (dyn Fn() -> Option<SupervisorState> + Sync),
    ) -> StartEnv<'a> {
        StartEnv {
            ws,
            notify: &|| {},
            clock: &|| 1_000,
            state,
            exec_ready: &|| Ok(()),
            startable: &|| true,
            poll: Duration::from_millis(1),
            timeout: Duration::from_secs(5),
        }
    }

    #[test]
    fn a_start_walks_the_boot_steps_and_attaches() {
        let ws = Workspace::default();
        let id = stopped_pane(&ws);
        ws.begin_start(id, StartupProgress::for_start(true, 0))
            .unwrap();
        // A second Start while this one runs is refused.
        assert!(ws
            .begin_start(id, StartupProgress::for_start(true, 0))
            .is_err());
        let state = script(vec![
            // The stopped sandbox's old state (ignored), then the new supervisor.
            Some(state(SandboxState::Stopped, "old", None, None)),
            Some(state(SandboxState::Starting, "new", Some("image"), None)),
            Some(state(SandboxState::Starting, "new", Some("guest"), None)),
            Some(state(SandboxState::Running, "new", None, None)),
        ]);
        let asked = Arc::new(Mutex::new(false));
        let flag = Arc::clone(&asked);
        run_start(
            &env(&ws, &state),
            id,
            PaneMode::Interactive,
            Some("old".into()),
            Box::new(move || {
                *flag.lock().unwrap() = true;
                Ok(())
            }),
        )
        .unwrap();
        let pane = ws
            .snapshot()
            .panes
            .into_iter()
            .find(|p| p.id == id)
            .unwrap();
        assert_eq!(
            pane.status,
            PaneStatus::Loading {
                step: crate::store::ATTACH_STEP.into()
            }
        );
        let steps = pane.startup.unwrap().steps;
        assert!(steps
            .iter()
            .filter(|s| s.id != ATTACH)
            .all(|s| s.state == StartupStepState::Done));
        assert!(*asked.lock().unwrap());
    }

    #[test]
    fn a_vm_that_exits_fails_the_start_with_its_reason() {
        let ws = Workspace::default();
        let id = stopped_pane(&ws);
        ws.begin_start(id, StartupProgress::for_start(true, 0))
            .unwrap();
        let state = script(vec![
            None,
            Some(state(SandboxState::Starting, "new", Some("guest"), None)),
            Some(state(
                SandboxState::Error,
                "new",
                None,
                Some("the VM exited (code 1) before its guest agent answered: Couldn't find or load libkrunfw.5.dylib"),
            )),
        ]);
        // The helper's answer never comes (it would time out later).
        let err = run_start(
            &env(&ws, &state),
            id,
            PaneMode::Interactive,
            None,
            Box::new(|| {
                std::thread::sleep(Duration::from_secs(2));
                Ok(())
            }),
        )
        .unwrap_err();
        assert!(err.message.contains("libkrunfw.5.dylib"), "{}", err.message);
        let pane = ws
            .snapshot()
            .panes
            .into_iter()
            .find(|p| p.id == id)
            .unwrap();
        // Stopped again (Start stays offered), its failing step marked.
        assert!(matches!(
            pane.status,
            PaneStatus::Stopped { failed: true, reason: Some(ref r), .. } if r.contains("libkrunfw")
        ));
        let failed: Vec<_> = pane
            .startup
            .unwrap()
            .steps
            .into_iter()
            .filter(|s| s.state == StartupStepState::Failed)
            .map(|s| s.id)
            .collect();
        assert_eq!(failed, ["guest"]);
    }

    #[test]
    fn a_refused_start_says_why_at_once() {
        let ws = Workspace::default();
        let id = stopped_pane(&ws);
        ws.begin_start(id, StartupProgress::for_start(false, 0))
            .unwrap();
        let old = Some(state(SandboxState::Stopped, "old", None, None));
        let state = script(vec![old]);
        let err = run_start(
            &env(&ws, &state),
            id,
            PaneMode::Headless,
            Some("old".into()),
            Box::new(|| {
                Err(ApiError::new(
                    crate::error::ApiErrorCode::Conflict,
                    "cannot start 'box': its env/secrets cannot be re-resolved",
                ))
            }),
        )
        .unwrap_err();
        assert!(err.message.contains("re-resolved"));
        let pane = ws
            .snapshot()
            .panes
            .into_iter()
            .find(|p| p.id == id)
            .unwrap();
        assert!(matches!(
            pane.status,
            PaneStatus::Stopped { failed: true, .. }
        ));
        assert!(
            !ws.create_failed(id),
            "a stopped sandbox exists: not a failed create"
        );
    }

    /// The row's (or drawer's) Open terminal on a sandbox that is still
    /// starting: a new pane, or one that showed it stopped, waits for the
    /// boot with its steps (no terminal open yet, no error), then attaches.
    #[test]
    fn a_pane_opened_on_a_starting_sandbox_waits_for_its_boot() {
        let ws = Workspace::default();
        let new = ws.add(NewPane::default(), None);
        let stopped = stopped_pane(&ws);
        for id in [new, stopped] {
            ws.begin_follow_start(id, StartupProgress::for_start(true, 0))
                .unwrap();
            let pane = ws
                .snapshot()
                .panes
                .into_iter()
                .find(|p| p.id == id)
                .unwrap();
            // Waiting for the boot: a start-up step, not the terminal's attach.
            assert!(
                matches!(pane.status, PaneStatus::Loading { ref step } if step != crate::store::ATTACH_STEP),
                "{:?}",
                pane.status
            );
            let state = script(vec![
                Some(state(SandboxState::Starting, "run", Some("image"), None)),
                Some(state(SandboxState::Starting, "run", Some("guest"), None)),
                Some(state(SandboxState::Running, "run", None, None)),
            ]);
            // Someone else started it: nothing to ask for, no old run to skip.
            run_start(
                &env(&ws, &state),
                id,
                PaneMode::Interactive,
                None,
                Box::new(|| Ok(())),
            )
            .unwrap();
            let pane = ws
                .snapshot()
                .panes
                .into_iter()
                .find(|p| p.id == id)
                .unwrap();
            assert_eq!(
                pane.status,
                PaneStatus::Loading {
                    step: crate::store::ATTACH_STEP.into()
                }
            );
            assert!(pane
                .startup
                .unwrap()
                .steps
                .iter()
                .any(|s| s.id == "guest" && s.state == StartupStepState::Done));
        }
    }

    #[test]
    fn a_followed_start_that_fails_shows_its_reason() {
        let ws = Workspace::default();
        let id = ws.add(NewPane::default(), None);
        ws.begin_follow_start(id, StartupProgress::for_start(true, 0))
            .unwrap();
        let state = script(vec![
            Some(state(SandboxState::Starting, "run", Some("guest"), None)),
            Some(state(
                SandboxState::Error,
                "run",
                None,
                Some("the guest agent did not answer within 90 s"),
            )),
        ]);
        run_start(
            &env(&ws, &state),
            id,
            PaneMode::Interactive,
            None,
            Box::new(|| Ok(())),
        )
        .unwrap_err();
        let pane = ws
            .snapshot()
            .panes
            .into_iter()
            .find(|p| p.id == id)
            .unwrap();
        assert!(matches!(
            pane.status,
            PaneStatus::Stopped { failed: true, reason: Some(ref r), .. } if r.contains("did not answer")
        ));
    }

    /// Only a pane that shows no live session follows a start; one already
    /// starting, restarting, stopping or live is left as it is.
    #[test]
    fn only_a_pane_without_a_live_session_follows_a_start() {
        let ws = Workspace::default();
        let sp = || StartupProgress::for_start(true, 0);
        let take = |status: PaneStatus| {
            let id = ws.add(NewPane::default(), None);
            ws.set_status(id, status);
            ws.begin_follow_start(id, sp()).is_some()
        };
        assert!(take(PaneStatus::Exited { code: Some(0) }));
        assert!(take(PaneStatus::Error { msg: "x".into() }));
        assert!(!take(PaneStatus::Connected));
        assert!(!take(PaneStatus::Stopping));
        assert!(!take(PaneStatus::Loading {
            step: crate::restart::RESTART_STEP.into()
        }));
        // A pane already following (or starting) keeps its steps.
        let id = ws.add(NewPane::default(), None);
        assert!(ws.begin_follow_start(id, sp()).is_some());
        assert!(ws.begin_follow_start(id, sp()).is_none());
        assert!(ws.begin_follow_start(999, sp()).is_none());
        // A pane stopped by a failed Start (its failed steps kept) follows the next one.
        let id = stopped_pane(&ws);
        ws.begin_start(id, sp()).unwrap();
        assert!(ws.fail_start(id, "boom".into(), true, 1));
        assert!(ws.begin_follow_start(id, sp()).is_some());
    }

    #[test]
    fn a_start_is_followed_only_while_its_supervisor_boots_it() {
        let starting = state(SandboxState::Starting, "run", Some("image"), None);
        assert!(follows_start(Some(&starting), true));
        // A state left by a supervisor that died.
        assert!(!follows_start(Some(&starting), false));
        let running = state(SandboxState::Running, "run", None, None);
        assert!(!follows_start(Some(&running), true));
        assert!(!follows_start(None, true));
    }
}
