//! What a pane shows while a stop or restart the app asked for runs
//! (`Pane.stopping`, the same step list as a start-up): only what the app
//! can read cheaply, never a timer.
//!
//! A stop (Stop, Kill, Remove, Recreate, Apply and recreate, `/stop`,
//! `/kill`): **Stopping the VM** while the run's VM process (`state.json`
//! `pid`) is alive · **Cleaning up** once it is gone while the supervisor
//! still answers (it tears down the network and the disk) · **Saving
//! project work** once the supervisor is gone while the request still runs
//! and it saves a clone (Kill, Remove, Recreate of a sandbox with a git
//! clone). A restart: Stopping the VM and Cleaning up for the old run, the
//! new run's boot phases (`state.json` `boot`), then Attaching terminal.
//! What the agent itself does as it stops is not visible to the app, so
//! there is no step for it.

use nanosb_host::supervisor::{boot, SandboxState, SupervisorState};

use crate::startup::{StartupProgress, StartupStep, StartupStepState};
use crate::store::ATTACH_STEP;

pub const VM_STOP: &str = "vm-stop";
pub const CLEANUP: &str = "cleanup";
pub const SAVE: &str = "save";
pub const ATTACH: &str = crate::startup::ATTACH;

fn step(id: &str, label: &str) -> StartupStep {
    StartupStep {
        id: id.to_string(),
        label: label.to_string(),
        state: StartupStepState::Pending,
        started_ms: None,
        elapsed_ms: None,
        detail: None,
        bytes_done: None,
        bytes_total: None,
    }
}

/// The steps of a stop, Stopping the VM active at `now_ms`.
pub fn for_stop(now_ms: u64) -> StartupProgress {
    let mut p = StartupProgress {
        steps: vec![
            step(VM_STOP, "Stopping the VM"),
            step(CLEANUP, "Cleaning up"),
        ],
    };
    p.advance(VM_STOP, None, None, now_ms);
    p
}

/// The steps of a restart: the old run's stop, the new run's boot phases,
/// Attaching terminal; Stopping the VM active at `now_ms`. `from_stopped`:
/// the sandbox was not running, so no stop happens: the list starts at the
/// boot phases.
pub fn for_restart(now_ms: u64, from_stopped: bool) -> StartupProgress {
    let mut steps = if from_stopped {
        Vec::new()
    } else {
        vec![
            step(VM_STOP, "Stopping the VM"),
            step(CLEANUP, "Cleaning up"),
        ]
    };
    steps.extend(
        boot::PHASES
            .iter()
            .map(|id| step(id, boot::phase_label(id).unwrap_or(id))),
    );
    steps.push(step(ATTACH, ATTACH_STEP));
    let first = steps[0].id.clone();
    let mut p = StartupProgress { steps };
    p.advance(&first, None, None, now_ms);
    p
}

/// The step a stop is at, from what is read: `state.json`, the VM process
/// alive, the supervisor's socket accepting a connection
/// ([`supervisor_answers`]), and whether the request saves project work.
/// A run still starting (a stop during a restart: no VM pid yet) is still
/// Stopping the VM. `None`: nothing left to show (the stop's own end
/// settles the pane).
pub fn stop_step(
    state: Option<&SupervisorState>,
    vm_alive: bool,
    supervisor_running: bool,
    saves: bool,
) -> Option<&'static str> {
    let starting = state.is_some_and(|s| s.state == SandboxState::Starting);
    if supervisor_running {
        Some(if vm_alive || starting {
            VM_STOP
        } else {
            CLEANUP
        })
    } else if saves {
        Some(SAVE)
    } else {
        None
    }
}

/// Where a restart of the run that started at `before` is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Seen {
    pub id: String,
    pub detail: Option<String>,
    pub bytes: Option<(u64, u64)>,
}

/// The step a restart is at, from `state.json` (`vm_alive`: its `pid` is a
/// live process). The old run (`started_at == before`) still active:
/// Stopping the VM while its VM lives, else Cleaning up. A new run
/// starting: its boot phase; running: Attaching terminal (only when the
/// old run is known: with none, a running state may still be the old
/// run). `None` when nothing can be read, or the run ended (the restart's
/// watcher says so).
pub fn restart_step(
    before: Option<&str>,
    state: Option<&SupervisorState>,
    vm_alive: bool,
) -> Option<Seen> {
    let state = state?;
    let seen = |id: &str| Seen {
        id: id.to_string(),
        detail: None,
        bytes: None,
    };
    let old = before == Some(state.started_at.as_str());
    match state.state {
        SandboxState::Stopped | SandboxState::Error => None,
        _ if old => Some(seen(if vm_alive { VM_STOP } else { CLEANUP })),
        SandboxState::Starting => Some(match &state.boot {
            Some(b) => Seen {
                id: b.phase.clone(),
                detail: b.detail.clone(),
                bytes: b.bytes_done.zip(b.bytes_total),
            },
            None => seen(boot::ADMISSION),
        }),
        SandboxState::Running if before.is_some() => Some(seen(ATTACH)),
        SandboxState::Running => None,
    }
}

/// Move `progress` to step `id` at `now_ms` (Saving project work is added
/// when it first runs). Never back: an id before the running step (or
/// unknown) changes nothing. `true` when anything changed.
pub fn apply(
    progress: &mut StartupProgress,
    id: &str,
    detail: Option<String>,
    bytes: Option<(u64, u64)>,
    now_ms: u64,
) -> bool {
    if id == SAVE && !progress.steps.iter().any(|s| s.id == SAVE) {
        progress.steps.push(step(SAVE, "Saving project work"));
    }
    let at = progress.steps.iter().position(|s| s.id == id);
    let running = progress
        .steps
        .iter()
        .position(|s| s.state == StartupStepState::Active);
    match (at, running) {
        (None, _) => return false,
        (Some(at), Some(running)) if at < running => return false,
        _ => {}
    }
    let before = progress.clone();
    progress.advance(id, detail, bytes, now_ms);
    *progress != before
}

/// What Stopping the VM says while a save of the sandbox's work moves on
/// (Windows: the work is saved before the VM stops), from `save-progress.json`.
pub fn save_detail(dir: &std::path::Path) -> Option<String> {
    nanosb_host::supervisor::save_progress::moving(dir).map(|p| saving_words(p.moved_bytes))
}

/// "Saving its work · 12 MB". Below 1 MB no size: git at work counts a little too
/// ([`nanosb_host::supervisor::save_progress`]).
pub fn saving_words(bytes: u64) -> String {
    match bytes < 1_000_000 {
        true => "Saving its work".to_string(),
        false => format!("Saving its work · {} MB", bytes.div_ceil(1_000_000)),
    }
}

/// Whether the VM process `pid` (`state.json` `pid`) is alive.
pub fn vm_alive(state: Option<&SupervisorState>) -> bool {
    let Some(pid) = state.filter(|s| s.state.is_active()).and_then(|s| s.pid) else {
        return false;
    };
    if pid <= 0 {
        return false;
    }
    pid_exists(pid)
}

/// Whether the supervisor of the sandbox in `dir` answers: its control
/// socket accepts a connection (or is busy accepting others), else a
/// starting or running `state.json` whose supervisor process is alive (as
/// `SupervisorClient::is_running`). The connect never blocks: a full
/// listen backlog reads as answering, not as a stall.
pub fn supervisor_answers(dir: &std::path::Path, state: Option<&SupervisorState>) -> bool {
    if socket_answers(&dir.join("control.sock")) {
        return true;
    }
    let Some(pid) = state
        .filter(|s| s.state.is_active())
        .and_then(|s| s.supervisor_pid)
        .filter(|p| *p > 0)
    else {
        return false;
    };
    pid_exists(pid)
}

/// `kill(pid, 0)` succeeds: the process exists and may be signalled.
#[cfg(unix)]
fn pid_exists(pid: i32) -> bool {
    // SAFETY: signal 0 only checks that the process exists.
    unsafe { libc::kill(pid, 0) == 0 }
}

/// The process exists (`nanosb_platform::process::is_alive`).
#[cfg(windows)]
fn pid_exists(pid: i32) -> bool {
    nanosb_platform::process::is_alive(pid)
}

/// A non-blocking connect to the Unix socket at `path`: accepted, or
/// refused only for a full backlog (`EAGAIN`) or in progress, answers.
#[cfg(unix)]
fn socket_answers(path: &std::path::Path) -> bool {
    use std::os::unix::ffi::OsStrExt;
    let bytes = path.as_os_str().as_bytes();
    // SAFETY: a plain socket(2) / connect(2) / close(2) on a zeroed sockaddr_un.
    unsafe {
        let mut addr: libc::sockaddr_un = std::mem::zeroed();
        if bytes.len() >= addr.sun_path.len() {
            return false;
        }
        addr.sun_family = libc::AF_UNIX as libc::sa_family_t;
        for (d, s) in addr.sun_path.iter_mut().zip(bytes) {
            *d = *s as libc::c_char;
        }
        let fd = libc::socket(libc::AF_UNIX, libc::SOCK_STREAM, 0);
        if fd < 0 {
            return false;
        }
        let flags = libc::fcntl(fd, libc::F_GETFL);
        libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK);
        let len = std::mem::size_of::<libc::sockaddr_un>() as libc::socklen_t;
        let rc = libc::connect(fd, &addr as *const _ as *const libc::sockaddr, len);
        let ok = rc == 0 || {
            let e = std::io::Error::last_os_error().raw_os_error();
            matches!(e, Some(libc::EAGAIN) | Some(libc::EINPROGRESS))
        };
        libc::close(fd);
        ok
    }
}

/// A connect to the supervisor's pipe ([`probe_pipe`]): accepted, or every
/// instance busy, answers. A pipe is not a file, so this is the existence
/// check as well.
#[cfg(windows)]
fn socket_answers(path: &std::path::Path) -> bool {
    probe_pipe(path).is_ok()
}

/// How long [`probe_pipe`] waits for its connect.
#[cfg(windows)]
pub const PIPE_PROBE_WAIT: std::time::Duration = std::time::Duration::from_millis(250);

/// Windows: whether something serves the pipe at `path`, without the
/// platform connect's wait of up to 5 s for a free instance (exactly the
/// case of a wedged supervisor). The connect runs on its own thread for at
/// most [`PIPE_PROBE_WAIT`]: still waiting then means every instance is
/// busy, which is served (`Ok`); so is a connect that gave up on a busy
/// pipe (`TimedOut`). While an earlier probe of the same pipe still waits,
/// the pipe is busy: `Ok` at once, with no second thread. Any other error
/// (no marker, no pipe, another user's pipe) is returned.
#[cfg(windows)]
pub fn probe_pipe(path: &std::path::Path) -> std::io::Result<()> {
    probe_pipe_within(path, PIPE_PROBE_WAIT)
}

#[cfg(windows)]
fn probe_pipe_within(path: &std::path::Path, wait: std::time::Duration) -> std::io::Result<()> {
    use std::sync::Mutex;
    static IN_FLIGHT: Mutex<Vec<std::path::PathBuf>> = Mutex::new(Vec::new());
    let in_flight = || IN_FLIGHT.lock().unwrap_or_else(|p| p.into_inner());
    {
        let mut busy = in_flight();
        if busy.iter().any(|p| p == path) {
            return Ok(());
        }
        busy.push(path.to_path_buf());
    }
    let owned = path.to_path_buf();
    let (tx, rx) = std::sync::mpsc::channel();
    let spawned = std::thread::Builder::new()
        .name("pipe-probe".into())
        .spawn(move || {
            let r = nanosb_platform::local::LocalStream::connect(&owned).map(drop);
            IN_FLIGHT
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .retain(|p| p != &owned);
            // The caller may have stopped waiting.
            tx.send(r).ok();
        });
    if let Err(e) = spawned {
        in_flight().retain(|p| p != path);
        return Err(e);
    }
    match rx.recv_timeout(wait) {
        Ok(Err(e)) if e.kind() == std::io::ErrorKind::TimedOut => Ok(()),
        Ok(r) => r,
        Err(_) => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::commands::workspace::StepKind;
    use nanosb_host::supervisor::BootProgress;

    fn ids(p: &StartupProgress, state: StartupStepState) -> Vec<&str> {
        p.steps
            .iter()
            .filter(|s| s.state == state)
            .map(|s| s.id.as_str())
            .collect()
    }

    fn state(started_at: &str, s: SandboxState, boot: Option<&str>) -> SupervisorState {
        SupervisorState {
            sandbox_name: "box".into(),
            state: s,
            pid: None,
            exit_code: None,
            started_at: started_at.into(),
            config_hash: String::new(),
            exited_at_ms: None,
            supervisor_pid: None,
            supervisor_created: None,
            boot: boot.map(|phase| BootProgress {
                phase: phase.into(),
                detail: Some("cached".into()),
                phase_started_at: String::new(),
                bytes_done: None,
                bytes_total: None,
            }),
            failure: None,
            workload_ended: false,
            notices: Vec::new(),
            exec_ready: false,
            ending: false,
            ended_unseen: false,
            stop_asked: false,
        }
    }

    #[test]
    fn a_stop_moves_from_the_vm_to_cleaning_up_to_saving() {
        let running = state("t1", SandboxState::Running, None);
        assert_eq!(stop_step(Some(&running), true, true, false), Some(VM_STOP));
        assert_eq!(stop_step(Some(&running), false, true, true), Some(CLEANUP));
        assert_eq!(stop_step(Some(&running), false, false, true), Some(SAVE));
        // Nothing to save: the stop's own end settles the pane.
        assert_eq!(stop_step(Some(&running), false, false, false), None);
        // A run still booting (a stop during a restart) has no VM pid yet: still Stopping the VM.
        let booting = state("t2", SandboxState::Starting, Some(boot::IMAGE));
        assert_eq!(stop_step(Some(&booting), false, true, false), Some(VM_STOP));

        let mut p = for_stop(1_000);
        assert_eq!(ids(&p, StartupStepState::Active), vec![VM_STOP]);
        assert!(
            !apply(&mut p, VM_STOP, None, None, 1_200),
            "same step: no change"
        );
        assert!(apply(&mut p, CLEANUP, None, None, 3_000));
        assert_eq!(p.steps[0].elapsed_ms, Some(2_000));
        assert!(apply(&mut p, SAVE, None, None, 3_500));
        assert_eq!(ids(&p, StartupStepState::Done), vec![VM_STOP, CLEANUP]);
        assert_eq!(ids(&p, StartupStepState::Active), vec![SAVE]);
        assert_eq!(p.steps[2].label, "Saving project work");
        assert_eq!(p.steps[1].elapsed_ms, Some(500));
    }

    #[test]
    fn a_restart_goes_through_the_stop_the_boot_phases_and_the_attach() {
        let old = state("t1", SandboxState::Running, None);
        assert_eq!(
            restart_step(Some("t1"), Some(&old), true).unwrap().id,
            VM_STOP
        );
        assert_eq!(
            restart_step(Some("t1"), Some(&old), false).unwrap().id,
            CLEANUP
        );
        let booting = state("t2", SandboxState::Starting, Some(boot::IMAGE));
        let seen = restart_step(Some("t1"), Some(&booting), false).unwrap();
        assert_eq!(
            (seen.id.as_str(), seen.detail.as_deref()),
            (boot::IMAGE, Some("cached"))
        );
        let starting = state("t2", SandboxState::Starting, None);
        assert_eq!(
            restart_step(Some("t1"), Some(&starting), false).unwrap().id,
            boot::ADMISSION
        );
        let back = state("t2", SandboxState::Running, None);
        assert_eq!(
            restart_step(Some("t1"), Some(&back), true).unwrap().id,
            ATTACH
        );
        let ended = state("t2", SandboxState::Error, None);
        assert_eq!(restart_step(Some("t1"), Some(&ended), false), None);
        assert_eq!(restart_step(Some("t1"), None, false), None);

        let mut p = for_restart(0, false);
        assert!(apply(&mut p, CLEANUP, None, None, 500));
        assert!(apply(&mut p, boot::IMAGE, Some("cached".into()), None, 900));
        assert!(apply(&mut p, ATTACH, None, None, 2_000));
        let done = ids(&p, StartupStepState::Done);
        assert_eq!(&done[..2], &[VM_STOP, CLEANUP]);
        assert!(done.contains(&boot::IMAGE));
        assert_eq!(ids(&p, StartupStepState::Active), vec![ATTACH]);
    }

    #[test]
    fn only_a_live_active_run_has_a_live_vm() {
        let mut s = state("t1", SandboxState::Running, None);
        assert!(!vm_alive(Some(&s)), "no pid");
        s.pid = Some(std::process::id() as i32);
        assert!(vm_alive(Some(&s)));
        s.state = SandboxState::Stopped;
        assert!(!vm_alive(Some(&s)), "a terminal state's pid may be reused");
        assert!(!vm_alive(None));
    }

    fn pane(ws: &crate::commands::workspace::Workspace, id: u32) -> crate::store::Pane {
        ws.snapshot()
            .panes
            .into_iter()
            .find(|p| p.id == id)
            .unwrap()
    }

    /// A stop shows its steps from the moment its panes show Stopping, they
    /// move as it goes, and a pane no longer stopping sends none.
    #[test]
    fn a_stopping_pane_carries_its_steps_until_it_has_stopped() {
        use crate::commands::workspace::Workspace;
        use crate::store::{NewPane, PaneStatus};
        let ws = Workspace::default();
        let new = |sandbox: &str| NewPane {
            sandbox: sandbox.into(),
            ..NewPane::default()
        };
        let a = ws.add(new("box"), None);
        let b = ws.add(new("other"), None);
        ws.set_status(a, PaneStatus::Connected);
        ws.set_status(b, PaneStatus::Connected);
        ws.begin_stopping("box");
        let stop = ws.claim_steps("box", StepKind::Stop);
        let steps = pane(&ws, a).stopping.expect("steps while stopping");
        assert_eq!(steps.active_label(), Some("Stopping the VM"));
        assert!(pane(&ws, b).stopping.is_none());

        assert!(ws.advance_stopping(
            "box",
            StepKind::Stop,
            stop,
            CLEANUP,
            None,
            None,
            u64::MAX / 2
        ));
        assert_eq!(
            pane(&ws, a).stopping.unwrap().active_label(),
            Some("Cleaning up")
        );
        assert!(
            !ws.advance_stopping(
                "box",
                StepKind::Stop,
                stop,
                CLEANUP,
                None,
                None,
                u64::MAX / 2
            ),
            "no change"
        );
        assert!(
            !ws.advance_stopping(
                "other",
                StepKind::Stop,
                ws.claim_steps("other", StepKind::Stop),
                CLEANUP,
                None,
                None,
                0
            ),
            "not stopping"
        );

        ws.set_status(
            a,
            PaneStatus::Stopped {
                code: Some(0),
                failed: false,
                reason: None,
                startable: true,
            },
        );
        assert!(
            pane(&ws, a).stopping.is_none(),
            "Stopped: the steps are gone"
        );
        assert!(!ws.advance_stopping("box", StepKind::Stop, stop, SAVE, None, None, 0));
    }

    /// A restart's panes show the restart's steps while Restarting.
    #[test]
    fn a_restarting_pane_carries_the_restart_steps() {
        use crate::commands::workspace::Workspace;
        use crate::store::{NewPane, PaneStatus};
        let ws = Workspace::default();
        let a = ws.add(
            NewPane {
                sandbox: "box".into(),
                ..NewPane::default()
            },
            None,
        );
        ws.set_status(a, PaneStatus::Connected);
        let marked = ws.begin_transition(
            "box",
            PaneStatus::Loading {
                step: crate::restart::RESTART_STEP.into(),
            },
        );
        ws.set_stopping(&marked, for_restart(0, false));
        let restart = ws.claim_steps("box", StepKind::Restart);
        let steps = pane(&ws, a).stopping.expect("restart steps");
        assert_eq!(
            steps.steps.last().map(|s| s.label.as_str()),
            Some(ATTACH_STEP)
        );
        assert!(ws.advance_stopping(
            "box",
            StepKind::Restart,
            restart,
            boot::IMAGE,
            Some("cached".into()),
            None,
            10
        ));
        assert_eq!(pane(&ws, a).stopping.unwrap().active_label(), Some("Image"));
        ws.set_status(a, PaneStatus::Connected);
        assert!(pane(&ws, a).stopping.is_none());
    }

    /// Steps never move back: an id before the running one changes nothing.
    #[test]
    fn a_save_under_way_is_said_with_its_size() {
        for little in [0, 1, 7200, 999_999] {
            assert_eq!(saving_words(little), "Saving its work");
        }
        assert_eq!(saving_words(12_300_000), "Saving its work · 13 MB");
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(save_detail(dir.path()), None);
        let now = nanosb_host::supervisor::save_progress::now_ms();
        let p = nanosb_host::supervisor::save_progress::SaveProgress {
            started_ms: now,
            moved_bytes: 2_000_000,
            moved_ms: now,
        };
        nanosb_host::supervisor::save_progress::write(dir.path(), &p).unwrap();
        assert_eq!(
            save_detail(dir.path()).as_deref(),
            Some("Saving its work · 2 MB")
        );
    }

    #[test]
    fn steps_never_move_back() {
        let mut p = for_restart(0, false);
        assert!(apply(&mut p, boot::IMAGE, None, None, 100));
        assert!(!apply(&mut p, VM_STOP, None, None, 200));
        assert!(!apply(&mut p, CLEANUP, None, None, 200));
        assert_eq!(ids(&p, StartupStepState::Active), vec![boot::IMAGE]);
    }

    /// A restart with no earlier run known never jumps to Attaching terminal
    /// on a running state (it cannot tell the old run from the new).
    #[test]
    fn a_restart_with_no_earlier_run_does_not_jump_to_the_attach() {
        let running = state("t1", SandboxState::Running, None);
        assert_eq!(restart_step(None, Some(&running), true), None);
        let booting = state("t1", SandboxState::Starting, Some(boot::ROOTFS));
        assert_eq!(
            restart_step(None, Some(&booting), false).unwrap().id,
            boot::ROOTFS
        );
    }

    /// A restart of a stopped sandbox starts at its boot phases: no stop happened.
    #[test]
    fn a_restart_of_a_stopped_sandbox_lists_no_stop() {
        let p = for_restart(0, true);
        assert_eq!(
            p.steps.first().map(|s| s.id.as_str()),
            Some(boot::ADMISSION)
        );
        assert!(!p.steps.iter().any(|s| s.id == VM_STOP || s.id == CLEANUP));
        assert_eq!(p.active_label(), Some("Checking resources"));
    }

    fn ws_with_box() -> (crate::commands::workspace::Workspace, u32) {
        use crate::commands::workspace::Workspace;
        use crate::store::{NewPane, PaneStatus};
        let ws = Workspace::default();
        let a = ws.add(
            NewPane {
                sandbox: "box".into(),
                ..NewPane::default()
            },
            None,
        );
        ws.set_status(a, PaneStatus::Connected);
        (ws, a)
    }

    fn restarting() -> crate::store::PaneStatus {
        crate::store::PaneStatus::Loading {
            step: crate::restart::RESTART_STEP.into(),
        }
    }

    /// A Stop refused during a restart gives the pane its restart steps back,
    /// and the restart's watcher moves them on again.
    #[test]
    fn a_refused_stop_during_a_restart_gives_back_the_restart_steps() {
        let (ws, a) = ws_with_box();
        let marked = ws.begin_transition("box", restarting());
        ws.set_stopping(&marked, for_restart(0, false));
        let restart = ws.claim_steps("box", StepKind::Restart);
        assert!(ws.advance_stopping(
            "box",
            StepKind::Restart,
            restart,
            boot::IMAGE,
            None,
            None,
            10
        ));
        let stopping = ws.begin_stopping("box");
        assert_eq!(
            pane(&ws, a).stopping.unwrap().active_label(),
            Some("Stopping the VM")
        );
        // The restart's watcher does not write over the stop's steps.
        assert!(!ws.advance_stopping(
            "box",
            StepKind::Restart,
            restart,
            boot::ROOTFS,
            None,
            None,
            20
        ));
        // The stop was refused: Restarting again, with its own steps.
        ws.end_stopping(&stopping, |before| before.clone());
        assert_eq!(pane(&ws, a).status, restarting());
        assert_eq!(pane(&ws, a).stopping.unwrap().active_label(), Some("Image"));
        assert!(ws.advance_stopping(
            "box",
            StepKind::Restart,
            restart,
            boot::ROOTFS,
            None,
            None,
            30
        ));
        assert_eq!(
            pane(&ws, a).stopping.unwrap().active_label(),
            Some("Root filesystem")
        );
    }

    /// One watcher owns a sandbox's steps: a newer stop's watcher takes
    /// over, the older one's writes are refused; a stop watcher never
    /// writes a restarting pane.
    #[test]
    fn a_newer_watcher_owns_the_steps() {
        let (ws, a) = ws_with_box();
        let marked = ws.begin_transition("box", restarting());
        ws.set_stopping(&marked, for_restart(0, false));
        let stop_old = ws.claim_steps("box", StepKind::Stop);
        assert!(
            !ws.advance_stopping("box", StepKind::Stop, stop_old, CLEANUP, None, None, 5),
            "a stop watcher never writes a restarting pane"
        );
        ws.begin_stopping("box");
        let stop_new = ws.claim_steps("box", StepKind::Stop);
        assert!(!ws.owns_steps("box", StepKind::Stop, stop_old));
        assert!(!ws.advance_stopping("box", StepKind::Stop, stop_old, CLEANUP, None, None, 10));
        assert!(ws.advance_stopping("box", StepKind::Stop, stop_new, CLEANUP, None, None, 10));
        assert_eq!(
            pane(&ws, a).stopping.unwrap().active_label(),
            Some("Cleaning up")
        );
    }

    /// Only a pane with a git clone has project work a stop saves.
    #[test]
    fn a_pane_without_a_clone_saves_nothing() {
        let (ws, a) = ws_with_box();
        assert!(!ws.has_clone(a));
        assert!(!ws.sandbox_has_clone("box"));
    }

    /// The poller's supervisor probe: a socket that accepts (or is busy) answers, none does not.
    #[test]
    fn the_supervisor_probe_never_blocks_and_reads_a_missing_socket_as_gone() {
        let dir = tempfile::tempdir().unwrap();
        let sock = dir.path().join("control.sock");
        assert!(!socket_answers(&sock));
        let _listener = nanosb_platform::local::LocalListener::bind(&sock).unwrap();
        assert!(socket_answers(&sock));
    }

    /// A supervisor that accepts nothing more (a wedged accept loop): one
    /// client holds the only free pipe instance (Windows) or a backlog slot
    /// (Unix). Every probe still answers at once, never after the
    /// platform's 5 s wait for a free instance.
    #[test]
    fn the_probe_of_a_busy_socket_answers_without_waiting() {
        let dir = tempfile::tempdir().unwrap();
        let sock = dir.path().join("a b é").join("control.sock");
        std::fs::create_dir_all(sock.parent().unwrap()).unwrap();
        let _listener = nanosb_platform::local::LocalListener::bind(&sock).unwrap();
        let _holder = nanosb_platform::local::LocalStream::connect(&sock).unwrap();
        for _ in 0..3 {
            let started = std::time::Instant::now();
            assert!(socket_answers(&sock));
            let took = started.elapsed();
            assert!(took < std::time::Duration::from_secs(2), "{took:?}");
        }
    }

    /// The Windows probe: a busy pipe answers within its wait, a second
    /// probe while the first still waits answers at once, and a missing
    /// pipe is an error.
    #[cfg(windows)]
    #[test]
    fn the_pipe_probe_stops_waiting_for_a_busy_pipe() {
        let dir = tempfile::tempdir().unwrap();
        let sock = dir.path().join("control.sock");
        assert!(probe_pipe(&sock).is_err());
        let _listener = nanosb_platform::local::LocalListener::bind(&sock).unwrap();
        let _holder = nanosb_platform::local::LocalStream::connect(&sock).unwrap();
        let started = std::time::Instant::now();
        probe_pipe_within(&sock, std::time::Duration::from_millis(200)).unwrap();
        let first = started.elapsed();
        assert!(first >= std::time::Duration::from_millis(150), "{first:?}");
        assert!(first < std::time::Duration::from_secs(2), "{first:?}");
        let started = std::time::Instant::now();
        probe_pipe_within(&sock, std::time::Duration::from_secs(3)).unwrap();
        assert!(
            started.elapsed() < std::time::Duration::from_millis(100),
            "the earlier probe still waits: busy"
        );
    }
}
