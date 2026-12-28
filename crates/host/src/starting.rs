//! One start of a sandbox at a time.
//!
//! A start under a used name works on the folder of the last run long before
//! its supervisor shows up: it clones the project, writes the plan and the
//! config, and removes the old `exec.sock`. Whoever starts a sandbox holds its
//! [`StartClaim`] from before the first of these until the start is over, so
//! nothing is changed under a sandbox that runs or that somebody else starts,
//! and `gc` leaves the folder alone. It is a file lock: a process that dies
//! gives it up.

use std::fs::File;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use nanosb_platform::fs::is_at;

use crate::supervisor::client::{Life, SupervisorClient};
use crate::supervisor::save_progress::StopWait;
use crate::supervisor::{SandboxState, SupervisorState};

/// The lock file in the sandbox's folder.
pub const LOCK_FILE: &str = "start.lock";

/// Beside it while a start clones its project: the clone, and the process that
/// makes it ([`StartClaim::works_in`]).
pub const CLONE_FILE: &str = "start-clone.json";

/// Beside it while nobody starts the sandbox: the claim is held so that the work of its
/// last run can be saved ([`StartClaim::saves_last_run`]).
pub const SAVES_FILE: &str = "last-run-saved";

/// The right to start one sandbox, given up when dropped.
#[derive(Debug)]
pub struct StartClaim {
    dir: PathBuf,
    /// The run whose state was there before, by its `started_at`.
    last_run: Option<String>,
    _lock: Lock,
}

/// The lock of a sandbox's folder. Not only closed at its end: a process that is being
/// spawned meanwhile has a copy until it runs its program, which can take a while on a
/// busy computer.
#[derive(Debug)]
struct Lock(File);

impl Drop for Lock {
    fn drop(&mut self) {
        let _ = self.0.unlock();
    }
}

/// How long a removal waits for a sandbox that was stopped a moment ago to end,
/// or for its start to be given up by the one who made it.
pub const REMOVE_WAIT: Duration = Duration::from_secs(5);

/// How long to wait for the claim of a start that the caller itself has just
/// stopped: whoever made it notices, and clears up after it.
pub const STOPPED_WAIT: Duration = Duration::from_secs(10);

/// How long a start waits for the last run's supervisor to end: one whose
/// restart failed, or that was told to stop. Longer while that saves the
/// sandbox's work and the save moves on ([`StopWait`]).
const ENDING_WAIT: Duration = Duration::from_secs(10);

/// [`ENDING_WAIT`] of one who has just stopped the sandbox: as long as any stop
/// takes (Docker inside has 25 s to end).
const STOPPED_ENDING_WAIT: Duration = Duration::from_secs(crate::apply::STOP_WAIT_SECS);

/// How long a supervisor that is ending is waited for.
enum Ending {
    /// By a start.
    Start(StopWait),
    /// By a removal, which comes back later: also while the work is saved.
    Removal(Instant),
}

impl Ending {
    fn start(base: Duration) -> Self {
        Self::Start(StopWait::new(base))
    }

    fn removal(within: Duration) -> Self {
        Self::Removal(Instant::now() + within)
    }

    fn over(&mut self, dir: &Path) -> bool {
        match self {
            Self::Start(wait) => wait.over(dir),
            Self::Removal(until) => Instant::now() >= *until,
        }
    }
}

/// The one who waits for a claim.
#[derive(Clone, Copy)]
pub struct Waiter<'a> {
    /// Tell the user what is waited for, when that takes longer than a second, and
    /// again how far it is.
    pub say: &'a dyn Fn(&str),
    /// Whether nobody wants the sandbox any more: then it is not claimed.
    pub gone: &'a dyn Fn() -> bool,
}

/// One who waits to the end, and is told on stderr.
const PATIENT: Waiter<'static> = Waiter {
    say: &|what| eprintln!("{what}"),
    gone: &|| false,
};

impl Waiter<'_> {
    fn stays(&self, name: &str) -> anyhow::Result<()> {
        anyhow::ensure!(
            !(self.gone)(),
            "the start of '{name}' was given up before it began"
        );
        Ok(())
    }
}

/// Claim the start of the sandbox in `dir`, once a supervisor that is on its way
/// out is gone. `Err`, with nothing changed: it runs, or is being started.
pub fn claim(dir: &Path) -> anyhow::Result<StartClaim> {
    claim_for(dir, &PATIENT)
}

/// One who only looks ([`under_way`]) holds the lock for an instant.
const LOOKED_AT: Duration = Duration::from_millis(200);

/// [`claim`], waiting up to `within` for somebody else's claim to be given up.
pub fn claim_within(dir: &Path, within: Duration) -> anyhow::Result<StartClaim> {
    claim_within_for(dir, within, &PATIENT)
}

/// [`claim`] for `waiter`.
pub fn claim_for(dir: &Path, waiter: &Waiter) -> anyhow::Result<StartClaim> {
    claim_as(dir, LOOKED_AT, ENDING_WAIT, waiter)
}

/// [`claim_within`] for `waiter`.
pub fn claim_within_for(
    dir: &Path,
    within: Duration,
    waiter: &Waiter,
) -> anyhow::Result<StartClaim> {
    claim_as(dir, within, STOPPED_ENDING_WAIT, waiter)
}

/// [`claim`] of a folder that is still a copy of another sandbox's: its state says
/// what that one does, so it is not asked whether this one runs ([`crate::forks`]).
pub(crate) fn claim_copy(dir: &Path) -> anyhow::Result<StartClaim> {
    let lock = lock(dir, LOOKED_AT, false, &PATIENT)?
        .map_err(|e| anyhow::anyhow!(nanosb_platform::sys::no_lock(&dir.join(LOCK_FILE), &e)))?;
    Ok(StartClaim {
        dir: dir.to_path_buf(),
        last_run: None,
        _lock: lock,
    })
}

fn claim_as(
    dir: &Path,
    within: Duration,
    ending: Duration,
    waiter: &Waiter,
) -> anyhow::Result<StartClaim> {
    let lock = take(dir, within, Ending::start(ending), true, waiter)?
        .map_err(|e| anyhow::anyhow!(nanosb_platform::sys::no_lock(&dir.join(LOCK_FILE), &e)))?;
    // Those that a start left which was killed.
    for file in [CLONE_FILE, SAVES_FILE] {
        let _ = std::fs::remove_file(dir.join(file));
    }
    let last = SupervisorClient::at(dir.to_path_buf()).read_state();
    Ok(StartClaim {
        dir: dir.to_path_buf(),
        last_run: last.map(|s| s.started_at),
        _lock: lock,
    })
}

/// Take the sandbox in `dir` for the caller alone: its lock ([`lock`], for which
/// it waits up to `within`) once nothing runs there. A supervisor that is on its
/// way out is waited for, as long as `ending` says and `waiter` stays. `Err` at once
/// when one runs.
fn take(
    dir: &Path,
    within: Duration,
    mut ending: Ending,
    create: bool,
    waiter: &Waiter,
) -> anyhow::Result<std::io::Result<Lock>> {
    let since = Instant::now();
    let lock = lock(dir, within, create, waiter)?;
    let down = wait_down(dir, &mut ending, since, waiter);
    if down.is_err() && create && lock.is_ok() {
        // Given up, or refused: nothing is left of a folder that was made for it.
        remove_empty(dir);
    }
    down.map(|()| lock)
}

/// Remove the folder `dir` of a start that wrote nothing: there is only the lock,
/// which the caller holds.
fn remove_empty(dir: &Path) {
    if std::fs::read_dir(dir).is_ok_and(|d| d.count() == 1) {
        let _ = std::fs::remove_file(dir.join(LOCK_FILE));
        let _ = std::fs::remove_dir(dir);
    }
}

/// Wait until nothing runs in `dir` ([`take`]).
fn wait_down(
    dir: &Path,
    ending: &mut Ending,
    since: Instant,
    waiter: &Waiter,
) -> anyhow::Result<()> {
    let client = SupervisorClient::at(dir.to_path_buf());
    let name = name(dir);
    let mut said: Option<(Instant, String)> = None;
    loop {
        let life = client.life();
        // Also before it gives up: a look can take seconds (a busy pipe).
        if life == Life::Ending && since.elapsed() >= Duration::from_secs(1) {
            let what = what_ends(dir, &name);
            let news = said
                .as_ref()
                .is_none_or(|(at, last)| at.elapsed() >= SAY_AGAIN && *last != what);
            if news {
                (waiter.say)(&what);
                said = Some((Instant::now(), what));
            }
        }
        waiter.stays(&name)?;
        match life {
            Life::Down => return Ok(()),
            Life::Up => {
                anyhow::bail!(
                    "sandbox '{name}' is already running (`nanosb stop {}` stops it)",
                    nanosb_platform::shell::word_or(&name, "name")
                )
            }
            Life::Ending if ending.over(dir) => {
                anyhow::bail!("sandbox '{name}' is still stopping. Try again in a moment")
            }
            Life::Ending => {}
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// How often one who waits is told how far the save is.
const SAY_AGAIN: Duration = match cfg!(test) {
    true => Duration::from_millis(500),
    false => Duration::from_secs(10),
};

/// What the last run of the sandbox `name` in `dir` still does.
fn what_ends(dir: &Path, name: &str) -> String {
    match crate::supervisor::save_progress::moving(dir) {
        Some(save) => format!(
            "Waiting for the last run of '{name}', which saves its work to the project{}...",
            crate::supervisor::save_progress::size(save.moved_bytes)
                .map_or_else(String::new, |size| format!(" ({size} so far)"))
        ),
        None => format!("Waiting for the last run of '{name}' to end..."),
    }
}

fn name(dir: &Path) -> std::borrow::Cow<'_, str> {
    dir.file_name().unwrap_or_default().to_string_lossy()
}

/// The lock of `dir`, made with the folder when `create`. `Err`: somebody else
/// holds it all the time. `Ok(Err)`: it can't be locked.
fn lock(
    dir: &Path,
    within: Duration,
    create: bool,
    waiter: &Waiter,
) -> anyhow::Result<std::io::Result<Lock>> {
    let path = dir.join(LOCK_FILE);
    let until = std::time::Instant::now() + within;
    loop {
        if create {
            std::fs::create_dir_all(dir)?;
        }
        match nanosb_platform::sys::try_lock_exclusive(&path) {
            Ok(Some(lock)) if is_at(&lock, &path) => return Ok(Ok(Lock(lock))),
            // Its folder was removed before the lock was got.
            Ok(Some(_)) if create => {}
            Ok(Some(_)) => return Ok(Err(std::io::ErrorKind::NotFound.into())),
            Ok(None) => {}
            // The folder went between the two.
            Err(e) if create && e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Ok(Err(e)),
        }
        waiter.stays(&name(dir))?;
        if std::time::Instant::now() >= until {
            anyhow::bail!(being_started(dir));
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// A sandbox's folder that nobody can start in.
#[derive(Debug)]
pub struct Held {
    dir: PathBuf,
    lock: Option<Lock>,
}

/// Hold the sandbox in `dir` for its removal, waiting up to `within` for a start
/// to be given up and for a supervisor that is ending. `Err`: it is still being
/// started, or it runs (a start that was waited for succeeded).
pub fn hold(dir: &Path, within: Duration) -> std::io::Result<Held> {
    let lock = take(dir, within, Ending::removal(within), false, &PATIENT)
        .map_err(std::io::Error::other)?;
    Ok(Held {
        dir: dir.to_path_buf(),
        // One that can't be locked can still be removed.
        lock: lock.ok(),
    })
}

impl Held {
    /// Delete the folder, unless the sandbox's disk may have what its project
    /// lacks ([`crate::deploy::refuse_removal`]): nobody deletes that without
    /// asking. One that is gone already (an ephemeral sandbox removes its own)
    /// counts as deleted.
    pub fn remove(self, sandboxes: &Path) -> std::io::Result<Option<PathBuf>> {
        self.remove_on(sandboxes, cfg!(windows))
    }

    fn remove_on(self, sandboxes: &Path, windows: bool) -> std::io::Result<Option<PathBuf>> {
        crate::deploy::refuse_removal_on(&self.dir, windows).map_err(std::io::Error::other)?;
        self.remove_anyway(sandboxes)
    }

    /// Delete the folder whatever is on its disk: the user said so. Refused for
    /// anything but a folder directly in `sandboxes`, whatever led here. Answers
    /// where the sandbox's activity log was kept, if its `monitor.keep` asked for
    /// that ([`crate::supervisor::keep_activity`]).
    pub fn remove_anyway(mut self, sandboxes: &Path) -> std::io::Result<Option<PathBuf>> {
        if self.dir.file_name().is_none() || self.dir.parent() != Some(sandboxes) {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                format!(
                    "{} is not a sandbox's folder in {}, so it was not removed",
                    self.dir.display(),
                    sandboxes.display()
                ),
            ));
        }
        let kept_logs = crate::supervisor::kept_activity_root(sandboxes);
        let kept = crate::supervisor::keep_activity(&self.dir, &kept_logs)?;
        let gone = |e: std::io::Error| match e.kind() {
            std::io::ErrorKind::NotFound if !self.dir.exists() => Ok(()),
            _ => Err(e),
        };
        std::fs::remove_dir_all(&self.dir)
            .or_else(gone)
            .or_else(|e| {
                // Where a file that is open keeps its folder, the lock goes first.
                self.lock.take().ok_or(e)?;
                std::fs::remove_dir_all(&self.dir).or_else(gone)
            })
            .map(|()| kept)
    }
}

impl StartClaim {
    /// The sandbox's folder: what prepares or spawns a start takes the claim for
    /// it, so nobody can forget to have one.
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// Say that the sandbox will work in `clone`, before that is made: its records
    /// say so only once the project is copied, which can take minutes. Whoever
    /// asks who works in a clone reads it with [`clone_named`]; without it they
    /// have to wait for the records.
    pub fn works_in(&self, clone: &Path) {
        let written = nanosb_platform::process::ProcessHandle::open(std::process::id() as i32)
            .and_then(|me| me.creation_stamp())
            .and_then(|stamp| {
                let named = serde_json::json!({
                    "pid": std::process::id(), "stamp": stamp, "clone": clone,
                });
                let tmp = self.dir.join(format!("{CLONE_FILE}.tmp"));
                std::fs::write(&tmp, named.to_string())?;
                std::fs::rename(&tmp, self.dir.join(CLONE_FILE))
            });
        if let Err(e) = written {
            eprintln!(
                "nanosb-host: the clone of '{}' was not noted: {e}",
                name(&self.dir)
            );
        }
    }

    /// Say to whoever wants to start the sandbox meanwhile what it is claimed for.
    pub fn saves_last_run(&self) {
        if let Err(e) = std::fs::write(self.dir.join(SAVES_FILE), "") {
            eprintln!(
                "nanosb-host: the save of '{}' was not noted: {e}",
                name(&self.dir)
            );
        }
    }

    /// `Err` when this is the claim on another sandbox than the one in `dir`.
    pub fn check(&self, dir: &Path) -> anyhow::Result<()> {
        anyhow::ensure!(
            self.dir == dir,
            "the start of '{}' was claimed, not that of '{}'",
            name(&self.dir),
            name(dir)
        );
        Ok(())
    }

    /// Whether this start's supervisor, which has ended by itself, wrote no last
    /// state: only its log says why.
    pub fn only_its_log_says_why(&self) -> bool {
        let state = SupervisorClient::at(self.dir.clone()).read_state();
        !state
            .is_some_and(|s| !s.state.is_active() && self.last_run.as_ref() != Some(&s.started_at))
    }

    /// The start was given up and its supervisor has ended: delete the folder of
    /// an ephemeral sandbox, down to the lock, which goes with the claim. Its
    /// supervisor could not, as the claim was held. Kept when the start failed
    /// (its state says why), or when something of it still runs.
    pub fn clear_ephemeral(&self) -> std::io::Result<()> {
        let config = std::fs::read(self.dir.join("config.json")).unwrap_or_default();
        let config: serde_json::Value = serde_json::from_slice(&config).unwrap_or_default();
        let client = SupervisorClient::at(self.dir.clone());
        // (One whose supervisor was killed says `error` too, while it was starting:
        // that is no failure that its state explains.)
        let failed = |s: SupervisorState| s.state == SandboxState::Error && !s.ended_unseen;
        if config["ephemeral"] != true
            || crate::deploy::kept_work(&self.dir).is_some()
            || client.read_state().is_some_and(failed)
            || !client.wait_down(Duration::ZERO)
        {
            return Ok(());
        }
        for entry in std::fs::read_dir(&self.dir)? {
            let entry = entry?;
            match entry.file_type()?.is_dir() {
                _ if entry.file_name() == LOCK_FILE => {}
                true => std::fs::remove_dir_all(entry.path())?,
                false => std::fs::remove_file(entry.path())?,
            }
        }
        Ok(())
    }
}

/// What the start under way in `dir` says of the clone the sandbox will work in
/// ([`StartClaim::works_in`]), as JSON. `None`: no start is under way, or it says
/// nothing; what the process of another one left does not count.
pub fn clone_named(dir: &Path) -> Option<String> {
    let text = std::fs::read_to_string(dir.join(CLONE_FILE)).ok()?;
    let named: serde_json::Value = serde_json::from_str(&text).ok()?;
    let pid = i32::try_from(named["pid"].as_i64()?).ok()?;
    let maker = nanosb_platform::process::ProcessHandle::open(pid).ok()?;
    let its = maker.creation_stamp().ok() == named["stamp"].as_u64();
    (its && under_way(dir)).then_some(text)
}

/// Whether somebody holds the claim on `dir` now; `true` when that can't be
/// told.
pub fn under_way(dir: &Path) -> bool {
    nanosb_platform::sys::is_locked(&dir.join(LOCK_FILE)).unwrap_or(true)
}

/// Whether somebody prepares a start in `dir` of which nothing runs yet. That is
/// said first ([`hold`], [`claim`] do), before a user is asked what may become of
/// the sandbox's disk. (One who only looks at the claim holds it for an instant.)
pub fn preparing(dir: &Path) -> bool {
    let until = Instant::now() + LOOKED_AT;
    while under_way(dir) {
        if SupervisorClient::at(dir.to_path_buf()).life() == Life::Up {
            return false;
        }
        if Instant::now() >= until {
            return true;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    false
}

/// What is said of the sandbox in `dir` that somebody else starts, or holds.
pub fn being_started(dir: &Path) -> String {
    let name = name(dir);
    if saving_last_run(dir) {
        return format!(
            "the last run of sandbox '{name}' is being saved to its project. Try again in a moment"
        );
    }
    format!(
        "sandbox '{name}' is already being started. Wait for it, or stop it with `nanosb stop {}`",
        nanosb_platform::shell::word_or(&name, "name")
    )
}

/// Whether the claim on the sandbox in `dir` is held for a save, and not for a start.
pub fn saving_last_run(dir: &Path) -> bool {
    dir.join(SAVES_FILE).exists()
}

impl Drop for StartClaim {
    /// A start that was given up before it wrote anything leaves no folder, nor
    /// does one that was cleared.
    fn drop(&mut self) {
        for file in [CLONE_FILE, SAVES_FILE] {
            let _ = std::fs::remove_file(self.dir.join(file));
        }
        remove_empty(&self.dir);
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use nanosb_platform::local::LocalListener;

    /// Given up. Not always at once: a process another test spawns has a copy of
    /// the lock's descriptor until it runs its program.
    pub(crate) fn given_up(dir: &Path) -> bool {
        (0..100).any(|_| {
            let free = !under_way(dir);
            if !free {
                std::thread::sleep(Duration::from_millis(20));
            }
            free
        })
    }

    #[test]
    fn a_sandbox_is_started_once_at_a_time() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("sandboxes").join("sb");
        assert!(!under_way(&dir));
        let first = claim(&dir).unwrap();
        assert!(under_way(&dir));
        let why = claim(&dir).unwrap_err().to_string();
        assert!(why.contains("already being started"), "{why}");
        // Or held for a save.
        first.saves_last_run();
        let why = claim(&dir).unwrap_err().to_string();
        assert!(why.contains("is being saved"), "{why}");
        drop(first);
        assert!(!dir.exists(), "nothing was written");
        // Nor by one whose client is gone before it has the claim.
        let left = Waiter {
            say: &|_| {},
            gone: &|| true,
        };
        claim_for(&dir, &left).unwrap_err();
        assert!(!dir.exists(), "a folder was left");

        // One that got further keeps its folder.
        let second = claim(&dir).unwrap();
        let why = hold(&dir, Duration::ZERO).unwrap_err().to_string();
        assert!(why.contains("`nanosb stop sb`"), "{why}");
        std::fs::write(dir.join("config.json"), "{}").unwrap();
        drop(second);
        assert!(given_up(&dir));

        // It runs: this process stands for its supervisor.
        let state = serde_json::json!({
            "sandbox_name": "sb", "state": "running", "pid": null, "exit_code": null,
            "started_at": "t", "config_hash": "h", "supervisor_pid": std::process::id(),
        });
        std::fs::write(dir.join("state.json"), state.to_string()).unwrap();
        let why = claim(&dir).unwrap_err().to_string();
        assert!(why.contains("already running"), "{why}");
        assert!(given_up(&dir));
    }

    /// Longer than any of these tests takes: what ends a wait before is what the
    /// test did.
    const LONG: Duration = Duration::from_secs(600);

    /// Have the state of the sandbox in `dir` say so; `pid`: its supervisor's.
    fn say_state(dir: &Path, state: &str, ending: bool, pid: Option<u32>) {
        let state = serde_json::json!({
            "sandbox_name": "sb", "state": state, "ending": ending, "pid": null,
            "exit_code": null, "started_at": "t", "config_hash": "h", "supervisor_pid": pid,
        });
        std::fs::write(dir.join("s.tmp"), state.to_string()).unwrap();
        std::fs::rename(dir.join("s.tmp"), dir.join("state.json")).unwrap();
    }

    /// A supervisor whose restart failed, or that was told to stop, answers for a
    /// moment longer: it is waited for. One that runs is refused at once.
    #[test]
    fn a_start_waits_for_a_supervisor_that_is_ending() {
        let root = tempfile::tempdir().unwrap();
        // This process stands for the supervisor.
        let me = Some(std::process::id());
        let silent = |what: &str| panic!("it is not waited for: {what}");
        for (at, ending) in [("error", false), ("running", true), ("starting", true)] {
            let dir = root.path().join(at);
            std::fs::create_dir(&dir).unwrap();
            let socket = LocalListener::bind(&dir.join("control.sock")).unwrap();
            let socket = std::cell::Cell::new(Some(socket));
            say_state(&dir, at, ending, me);
            // Asked at each look: it ends once the start has looked twice.
            let looks = std::cell::Cell::new(0);
            let gone = || {
                looks.set(looks.get() + 1);
                if looks.get() == 2 {
                    drop(socket.take());
                    let _ = std::fs::remove_file(dir.join("control.sock"));
                    if ending {
                        say_state(&dir, "stopped", false, None);
                    }
                }
                false
            };
            let waiter = Waiter {
                say: &|_| {},
                gone: &gone,
            };
            let claimed = claim_as(&dir, LONG, LONG, &waiter);
            claimed.unwrap_or_else(|e| panic!("{at}: {e}"));
            assert!(looks.get() >= 2, "{at}: {}", looks.get());
        }

        let dir = root.path().join("runs");
        std::fs::create_dir(&dir).unwrap();
        let _socket = LocalListener::bind(&dir.join("control.sock")).unwrap();
        say_state(&dir, "running", false, me);
        let waiter = Waiter {
            say: &silent,
            ..PATIENT
        };
        let why = claim_as(&dir, LONG, LONG, &waiter).unwrap_err().to_string();
        assert!(why.contains("already running"), "{why}");

        // One that takes too long is not started over, and is told as it is.
        say_state(&dir, "running", true, me);
        let said = std::cell::RefCell::new(Vec::new());
        let say = |what: &str| said.borrow_mut().push(what.to_string());
        let waiter = Waiter {
            say: &say,
            ..PATIENT
        };
        let ending = Ending::start(Duration::from_secs(2));
        let why = take(&dir, LONG, ending, true, &waiter).unwrap_err();
        assert!(why.to_string().contains("still stopping"), "{why}");
        assert_eq!(
            said.take(),
            ["Waiting for the last run of 'runs' to end..."]
        );

        // Nobody waits for it any more: it is not claimed, also once it could be.
        let asked = std::cell::Cell::new(0);
        let waiter = Waiter {
            say: &|_| {},
            gone: &|| asked.replace(asked.get() + 1) >= 3,
        };
        let why = claim_as(&dir, LONG, LONG, &waiter).unwrap_err().to_string();
        assert!(why.contains("was given up"), "{why}");
        assert!(given_up(&dir));
        say_state(&dir, "stopped", false, None);
        let why = claim_as(&dir, LONG, LONG, &waiter).unwrap_err().to_string();
        assert!(why.contains("was given up"), "{why}");
    }

    /// A stop that saves the sandbox's work takes as long as that needs: a start is
    /// not refused while the save moves on. It is told how far that is, again and
    /// again, nothing twice, and that the rest of the stop is waited for then.
    #[test]
    fn a_start_waits_for_a_save_that_moves_on() {
        use crate::supervisor::save_progress::{self, SaveProgress};
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("saves");
        std::fs::create_dir(&dir).unwrap();
        let moved = |mb: u64| {
            let now_ms = save_progress::now_ms();
            let moves = SaveProgress {
                started_ms: now_ms,
                moved_bytes: mb * 1_000_000,
                moved_ms: now_ms,
            };
            save_progress::write(&dir, &moves).unwrap();
        };
        // This process stands for the supervisor. It goes on whenever the one who
        // waits was told something.
        say_state(&dir, "running", true, Some(std::process::id()));
        moved(1);
        let said = std::cell::RefCell::new(Vec::new());
        let say = |what: &str| {
            let mut said = said.borrow_mut();
            said.push(what.to_string());
            match said.len() {
                n @ (1 | 2) => moved(n as u64 + 1),
                3 => save_progress::clear(&dir),
                _ => say_state(&dir, "stopped", true, None),
            }
        };
        let waiter = Waiter {
            say: &say,
            ..PATIENT
        };
        // (Nothing is said in the first second: it waits longer than this.)
        let short = Duration::from_millis(300);
        let taken = take(&dir, LONG, Ending::start(short), true, &waiter);
        assert!(taken.is_ok(), "{taken:?}");
        drop(taken);
        let saves = |mb| {
            format!("Waiting for the last run of 'saves', which saves its work to the project ({mb} MB so far)...")
        };
        let ends = "Waiting for the last run of 'saves' to end...".to_string();
        assert_eq!(said.take(), [saves(1), saves(2), saves(3), ends]);

        // One who waits for less than a whole stop, with nothing that moves.
        let refused = |ending| {
            let why = take(&dir, LONG, ending, true, &PATIENT).unwrap_err();
            assert!(why.to_string().contains("still stopping"), "{why}");
        };
        say_state(&dir, "running", true, Some(std::process::id()));
        refused(Ending::start(short));
        // And a removal does not wait for a save.
        moved(1);
        refused(Ending::removal(short));
    }

    /// Whoever has just stopped the sandbox waits as long as any stop takes.
    #[test]
    fn a_start_after_a_stop_waits_for_an_ordinary_stop() {
        assert!(STOPPED_ENDING_WAIT.as_secs() >= crate::apply::STOP_WAIT_SECS);
    }

    /// A removal that waited for a start, which then succeeded.
    #[test]
    fn a_sandbox_that_runs_by_then_is_not_removed() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("sb");
        let claim = claim(&dir).unwrap();
        let starter = std::thread::spawn({
            let dir = dir.clone();
            move || {
                std::thread::sleep(Duration::from_millis(200));
                let state = serde_json::json!({
                    "sandbox_name": "sb", "state": "running", "pid": null, "exit_code": null,
                    "started_at": "t", "config_hash": "h", "supervisor_pid": std::process::id(),
                });
                std::fs::write(dir.join("state.json"), state.to_string()).unwrap();
                std::fs::write(dir.join("rw.ext4"), "disk").unwrap();
                drop(claim);
            }
        });
        let removed = hold(&dir, Duration::from_secs(1)).and_then(|held| held.remove(root.path()));
        starter.join().unwrap();
        assert!(dir.join("rw.ext4").exists());
        let why = removed.unwrap_err().to_string();
        assert!(why.contains("already running"), "{why}");
    }

    /// A sandbox whose `monitor.keep` is on leaves its activity log behind,
    /// whoever removes it.
    #[test]
    fn a_removal_keeps_the_activity_log_that_is_to_be_kept() {
        let home = tempfile::tempdir().unwrap();
        let sandboxes = home.path().join("sandboxes");
        for keep in [true, false] {
            let dir = sandboxes.join("sb");
            std::fs::create_dir_all(dir.join("activity")).unwrap();
            std::fs::write(dir.join("activity/activity.jsonl"), "{}").unwrap();
            let config = serde_json::json!({ "monitor": { "keep": keep } });
            std::fs::write(dir.join("config.json"), config.to_string()).unwrap();
            let held = hold(&dir, Duration::ZERO).unwrap();
            let kept = held.remove(&sandboxes).unwrap();
            assert!(!dir.exists());
            assert_eq!(kept.is_some(), keep);
            if let Some(kept) = kept {
                assert!(kept.starts_with(home.path().join("monitor/kept")));
                assert!(kept.join("activity.jsonl").is_file());
            }
        }
    }

    /// An ephemeral sandbox removes its folder itself.
    #[test]
    fn a_folder_that_is_gone_counts_as_removed() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("sb");
        std::fs::create_dir(&dir).unwrap();
        let held = hold(&dir, Duration::ZERO).unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
        held.remove(root.path()).unwrap();
        hold(&dir, Duration::ZERO)
            .unwrap()
            .remove(root.path())
            .unwrap();
        assert!(!dir.exists());
    }

    /// A sandbox whose workspace is on its own disk (Windows) goes only on the
    /// user's word, also when its last save is recorded as complete.
    #[test]
    fn a_removal_takes_no_record_for_a_yes() {
        let root = tempfile::tempdir().unwrap();
        let (dir, project) = (root.path().join("sb"), root.path().join("app"));
        std::fs::create_dir(&dir).unwrap();
        let head = crate::deploy::tests::saved_project(&project);
        let config = serde_json::json!({"project": {"path": project, "mount_point": "/work"}});
        std::fs::write(dir.join("config.json"), config.to_string()).unwrap();
        std::fs::write(dir.join("deploy.json"), r#"{"extra_mounts_json":"[]"}"#).unwrap();
        let state = r#"{"sandbox_name":"sb","state":"stopped","pid":null,"exit_code":0,"started_at":"t","config_hash":"h","exec_ready":true}"#;
        std::fs::write(dir.join("state.json"), state).unwrap();
        let at = format!("refs/nanosb/a1 (commit {})", &head[..12]);
        let saved = (head, "refs/nanosb/a1".to_string());
        crate::deploy::record_work(&dir, "t", Ok(saved)).unwrap();
        let hold = || hold(&dir, REMOVE_WAIT).unwrap();
        let why = hold().remove_on(root.path(), true).unwrap_err().to_string();
        assert!(why.contains(&at), "{why}");
        assert!(why.contains("--discard-unsaved sb"), "{why}");
        assert!(dir.join("work.json").exists());
        hold().remove_anyway(root.path()).unwrap();
        assert!(!dir.exists());
    }

    /// Whatever path a removal is given, only a folder directly in the folder of
    /// the sandboxes goes. (All of them lie in the test's own folder.)
    #[test]
    fn only_a_folder_directly_in_the_sandboxes_folder_is_removed() {
        let tmp = tempfile::tempdir().unwrap();
        let sandboxes = tmp.path().join("home").join("sandboxes");
        let (one, elsewhere) = (sandboxes.join("one"), tmp.path().join("elsewhere"));
        for dir in [one.join("state"), elsewhere.clone()] {
            std::fs::create_dir_all(dir).unwrap();
        }
        for dir in [
            sandboxes.clone(),
            sandboxes.join(""),
            sandboxes.join("."),
            sandboxes.join(".."),
            sandboxes.join("../../elsewhere"),
            one.join("state"),
            one.join(".."),
            elsewhere.clone(),
        ] {
            let held = Held { dir, lock: None };
            let dir = held.dir.display().to_string();
            let e = held.remove(&sandboxes).unwrap_err();
            assert_eq!(e.kind(), std::io::ErrorKind::InvalidInput, "{dir}");
            assert!(one.join("state").is_dir() && elsewhere.is_dir(), "{dir}");
        }
        let held = hold(&one, Duration::ZERO).unwrap();
        held.remove(&sandboxes).unwrap();
        assert!(!one.exists() && sandboxes.is_dir());
    }

    #[test]
    fn a_claim_is_given_up_although_a_copy_of_its_lock_is_open() {
        let root = tempfile::tempdir().unwrap();
        let claimed = claim(root.path()).unwrap();
        let _copy = claimed._lock.0.try_clone().unwrap();
        assert!(under_way(root.path()));
        std::fs::write(root.path().join("config.json"), "{}").unwrap();
        drop(claimed);
        // Nor does what a removal held.
        let held = hold(root.path(), Duration::ZERO).unwrap();
        let _copy = held.lock.as_ref().unwrap().0.try_clone().unwrap();
        drop(held);
        claim(root.path()).unwrap();
    }

    /// A lock on a file that is no longer there keeps nobody out.
    #[test]
    fn a_lock_whose_folder_was_removed_is_no_claim() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("sb");
        std::fs::create_dir(&dir).unwrap();
        let path = dir.join(LOCK_FILE);
        let old = nanosb_platform::sys::lock_exclusive(&path).unwrap();
        assert!(is_at(&old, &path));
        std::fs::remove_file(&path).unwrap();
        assert!(!is_at(&old, &path));
        let claimed = claim(&dir).unwrap();
        assert!(!is_at(&old, &path));
        assert!(under_way(&dir));
        drop(claimed);

        assert!(given_up(&dir));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("config.json"), "{}").unwrap();
        hold(&dir, Duration::ZERO)
            .unwrap()
            .remove(root.path())
            .unwrap();
        assert!(!dir.exists());
    }
}
