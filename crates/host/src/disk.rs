//! `/disk` and `/gc`: the nanosb state directory's sizes and the dead
//! supervisor directories a gc reclaims. Shared by the TUI and the desktop
//! app; every function takes the state root explicitly (the TUI passes
//! `~/.nanosandbox`, tests a temp dir).

use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

/// The state subdirectories `/disk` reports, as `(label, dir)`.
pub const DISK_DIRS: &[(&str, &str)] = &[
    ("clones", "clones"),
    ("sandboxes", "sandboxes"),
    ("sessions", "sessions"),
    ("bundles", "bundles"),
    ("images", "images"),
];

/// Sum the on-disk size of a directory tree (best-effort).
///
/// On unix this counts allocated blocks, not the apparent length: the sparse
/// Docker data disk (`docker-data.img`, 20 GiB apparent by default) lives in
/// the sandbox dir and must only count what the guest has actually written.
pub fn dir_size(path: &Path) -> u64 {
    let mut total = 0u64;
    let mut stack = vec![path.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for e in entries.flatten() {
            if let Ok(meta) = e.metadata() {
                if meta.is_dir() {
                    stack.push(e.path());
                } else {
                    total += allocated_size(&meta);
                }
            }
        }
    }
    total
}

#[cfg(unix)]
fn allocated_size(meta: &std::fs::Metadata) -> u64 {
    use std::os::unix::fs::MetadataExt;
    meta.blocks().saturating_mul(512)
}

#[cfg(not(unix))]
fn allocated_size(meta: &std::fs::Metadata) -> u64 {
    meta.len()
}

/// `1.5 MiB`-style size, as `/disk` prints it.
pub fn human_size(bytes: u64) -> String {
    const UNITS: [&str; 4] = ["B", "KiB", "MiB", "GiB"];
    let mut v = bytes as f64;
    let mut i = 0;
    while v >= 1024.0 && i < UNITS.len() - 1 {
        v /= 1024.0;
        i += 1;
    }
    format!("{:.1} {}", v, UNITS[i])
}

/// What `/disk` calls the replaced disks that are kept in sandboxes' folders
/// ([`crate::supervisor::disk_swap`]). `sandboxes` is without them.
pub const KEPT_DISKS: &str = "kept disks";

/// `/disk`: `(label, bytes)` for each of [`DISK_DIRS`] that exists under
/// `root`, and [`KEPT_DISKS`] when there are any.
pub fn usage(root: &Path) -> Vec<(&'static str, u64)> {
    let kept: Vec<PathBuf> = std::fs::read_dir(root.join("sandboxes"))
        .into_iter()
        .flatten()
        .flatten()
        .flat_map(|e| crate::supervisor::disk_swap::kept_disks(&e.path()))
        .collect();
    let size = |p: &PathBuf| std::fs::symlink_metadata(p).map_or(0, |m| allocated_size(&m));
    let replaced: u64 = kept.iter().map(size).sum();
    DISK_DIRS
        .iter()
        .filter_map(|(label, sub)| {
            let p = root.join(sub);
            p.exists().then(|| match *label {
                "sandboxes" => (*label, dir_size(&p).saturating_sub(replaced)),
                _ => (*label, dir_size(&p)),
            })
        })
        .chain((!kept.is_empty()).then_some((KEPT_DISKS, replaced)))
        .collect()
}

/// `/disk` as the TUI prints it.
pub fn usage_lines(usage: &[(&str, u64)]) -> Vec<String> {
    let mut lines = vec!["nanosb state disk usage:".to_string()];
    lines.extend(
        usage
            .iter()
            .map(|(label, bytes)| format!("  {:<10} {}", label, human_size(*bytes))),
    );
    if usage.iter().any(|(label, _)| *label == KEPT_DISKS) {
        lines.push(
            "  (kept as rw-<why>.ext4, like rw-damaged.ext4, in the folders of their sandboxes; delete them once you don't need them)"
                .to_string(),
        );
    }
    lines
}

/// What `/gc` found under the state root.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct GcScan {
    /// `<root>/sandboxes/<name>` directories proven dead: stopped, crashed
    /// or never started ([`gc_may_be_live`] is false).
    pub dead_dirs: Vec<PathBuf>,
    /// Stopped sandbox dirs left alone: their disk may have what their
    /// project lacks ([`crate::deploy::kept_work`]). Sorted.
    pub kept: Vec<PathBuf>,
    /// Directories under `<root>/clones` (reported, never removed by `/gc`).
    pub clone_trees: usize,
}

/// How long a `control.sock` that does not answer still protects its
/// sandbox dir: a supervisor may be starting, or briefly too busy to accept.
pub const SOCKET_GRACE: Duration = Duration::from_secs(10 * 60);

/// Process and clock facts gc's liveness check depends on: a seam so the
/// PID-reuse and boot-time rules are testable.
pub trait HostFacts {
    /// Whether process `pid` exists: `Some(false)` only when `kill(pid, 0)`
    /// fails with `ESRCH`; `Some(true)` when it succeeds or fails with
    /// `EPERM`; `None` for anything else (cannot tell).
    fn pid_alive(&self, pid: i32) -> Option<bool>;
    /// When the host last booted; `None` when it cannot be read.
    fn boot_time(&self) -> Option<SystemTime>;
}

/// [`HostFacts`] of the running host.
pub struct SystemFacts;

impl HostFacts for SystemFacts {
    #[cfg(windows)]
    fn pid_alive(&self, pid: i32) -> Option<bool> {
        if pid <= 0 {
            return None;
        }
        Some(nanosb_platform::process::is_alive(pid))
    }

    #[cfg(unix)]
    fn pid_alive(&self, pid: i32) -> Option<bool> {
        if pid <= 0 {
            return None;
        }
        // kill(pid, 0) sends no signal.
        let rc = unsafe { libc::kill(pid, 0) };
        if rc == 0 {
            return Some(true);
        }
        match std::io::Error::last_os_error().raw_os_error() {
            Some(libc::ESRCH) => Some(false),
            Some(libc::EPERM) => Some(true),
            _ => None,
        }
    }

    fn boot_time(&self) -> Option<SystemTime> {
        host_boot_time()
    }
}

/// The host's boot time: `sysctl kern.boottime` on macOS.
#[cfg(target_os = "macos")]
pub fn host_boot_time() -> Option<SystemTime> {
    let mut tv = libc::timeval {
        tv_sec: 0,
        tv_usec: 0,
    };
    let mut len = std::mem::size_of::<libc::timeval>();
    let name = c"kern.boottime";
    // SAFETY: `tv`/`len` describe a writable timeval-sized buffer.
    let rc = unsafe {
        libc::sysctlbyname(
            name.as_ptr(),
            (&mut tv as *mut libc::timeval).cast(),
            &mut len,
            std::ptr::null_mut(),
            0,
        )
    };
    if rc != 0 || tv.tv_sec <= 0 {
        return None;
    }
    Some(
        SystemTime::UNIX_EPOCH
            + Duration::from_secs(tv.tv_sec as u64)
            + Duration::from_micros(tv.tv_usec.max(0) as u64),
    )
}

/// The host's boot time: `btime` in `/proc/stat` on Linux.
#[cfg(target_os = "linux")]
pub fn host_boot_time() -> Option<SystemTime> {
    parse_proc_stat_btime(&std::fs::read_to_string("/proc/stat").ok()?)
}

/// The host's boot time: now minus `GetTickCount64` on Windows.
#[cfg(windows)]
pub fn host_boot_time() -> Option<SystemTime> {
    let ms = nanosb_platform::process::boot_time_ms().ok()?;
    Some(SystemTime::UNIX_EPOCH + Duration::from_millis(ms))
}

/// The host's boot time (unknown on this platform).
#[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
pub fn host_boot_time() -> Option<SystemTime> {
    None
}

/// `btime <secs>` from `/proc/stat` text.
#[cfg_attr(not(any(test, target_os = "linux")), allow(dead_code))]
fn parse_proc_stat_btime(stat: &str) -> Option<SystemTime> {
    let secs: u64 = stat
        .lines()
        .find_map(|l| l.strip_prefix("btime "))?
        .trim()
        .parse()
        .ok()?;
    Some(SystemTime::UNIX_EPOCH + Duration::from_secs(secs))
}

/// Whether gc must treat the sandbox dir `dir` as live (never collect it).
/// Fail-safe: a dir is collectable only with positive evidence that its
/// supervisor is gone, and any I/O error counts as "may be live". It is
/// collectable (`false`) only when `control.sock` does not answer and one
/// of these holds:
///
/// 1. **Stopped:** `state.json` parses to a terminal state (`stopped` /
///    `error`), there is no fresh `.reserving` admission marker (see 3: it is
///    being started again), and there is no `control.sock` file, or both the dir and the
///    socket file changed at least [`SOCKET_GRACE`] before `now`.
/// 2. **Crashed:** `state.json` parses to a non-terminal state (`starting` /
///    `running`), the dir and any `control.sock` file changed at least
///    [`SOCKET_GRACE`] before `now`, and the supervisor is provably gone:
///    its `started_at` is before the host's last boot (so a live process
///    with the same PID is a reuse), or its `supervisor_pid` does not exist
///    (`kill(pid, 0)` → `ESRCH`). A missing PID, a PID that exists after
///    a same-boot start, or a boot time / `started_at` that cannot be read
///    keep it.
/// 3. **Never started:** there is no `state.json` (`NotFound`), no
///    `control.sock` file, no `.reserving` admission marker younger than
///    [`SOCKET_GRACE`], and the dir changed at least [`SOCKET_GRACE`]
///    before `now` (a create that failed or was rejected).
///
/// A dir whose start is under way ([`crate::starting`]) is kept whatever it
/// holds: until the new supervisor writes, its state is the last run's.
/// An unreadable or unparseable `state.json`, an unreadable age, or an
/// `lstat` error other than "not found" keep the dir.
pub fn gc_may_be_live(dir: &Path, now: SystemTime) -> bool {
    gc_may_be_live_with(dir, now, &SystemFacts)
}

/// [`gc_may_be_live`] with the host facts injected.
pub fn gc_may_be_live_with(dir: &Path, now: SystemTime, facts: &dyn HostFacts) -> bool {
    let sock = dir.join("control.sock");
    if crate::supervisor::client::is_served(&sock) {
        return true;
    }
    if crate::starting::under_way(dir) {
        return true;
    }
    // A VM may outlive a supervisor that was killed.
    if crate::supervisor::vm::vm_of(dir) != crate::supervisor::vm::Vm::Gone {
        return true;
    }
    // `symlink_metadata`: a socket file exists whatever it points at. Only
    // `NotFound` means there is none; any other error may hide a live one.
    let sock_meta = match socket_file(std::fs::symlink_metadata(&sock)) {
        Ok(m) => m,
        Err(()) => return true,
    };
    let Ok(dir_meta) = std::fs::metadata(dir) else {
        return true;
    };
    // An age that cannot be read counts as young.
    let old = |m: &std::fs::Metadata| {
        m.modified()
            .or_else(|_| m.created())
            .ok()
            .and_then(|t| now.duration_since(t).ok())
            .is_some_and(|age| age >= SOCKET_GRACE)
    };
    let reserved = || match std::fs::symlink_metadata(dir.join(".reserving")) {
        Ok(m) => !old(&m),
        Err(e) => e.kind() != std::io::ErrorKind::NotFound,
    };
    let text = match std::fs::read_to_string(dir.join("state.json")) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            // Never started (3).
            if sock_meta.is_some() || !old(&dir_meta) {
                return true;
            }
            return reserved();
        }
        Err(_) => return true,
    };
    let Ok(state) = serde_json::from_str::<crate::supervisor::SupervisorState>(&text) else {
        return true;
    };
    if !state.state.is_active() {
        // Stopped (1).
        if reserved() {
            return true;
        }
        return match &sock_meta {
            None => false,
            Some(m) => !(old(&dir_meta) && old(m)),
        };
    }
    // Crashed (2).
    if !old(&dir_meta) || sock_meta.as_ref().is_some_and(|m| !old(m)) {
        return true;
    }
    let started_before_boot = chrono::DateTime::parse_from_rfc3339(&state.started_at)
        .ok()
        .map(SystemTime::from)
        .zip(facts.boot_time())
        .is_some_and(|(started, boot)| started < boot);
    if started_before_boot {
        return false;
    }
    match state.supervisor_pid {
        Some(pid) if pid > 0 => facts.pid_alive(pid) != Some(false),
        _ => true,
    }
}

/// What an `lstat` of `control.sock` says: `Ok(Some(_))` a socket file
/// exists, `Ok(None)` there is none (only `NotFound` means that), `Err(())`
/// it cannot be told (permissions, I/O): treated as maybe live.
fn socket_file(res: std::io::Result<std::fs::Metadata>) -> Result<Option<std::fs::Metadata>, ()> {
    match res {
        Ok(m) => Ok(Some(m)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(_) => Err(()),
    }
}

/// The project clones the desktop app's `workspace.json` panes hold (every
/// `worktree_base`), under the state root `home`. A missing file holds
/// none; an unreadable or corrupt one is an error, and `nanosb gc` then
/// leaves every clone alone (fail closed).
pub fn desktop_clones(home: &Path) -> Result<std::collections::HashSet<PathBuf>, String> {
    let file = home.join("desktop").join("workspace.json");
    let text = match std::fs::read_to_string(&file) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Default::default()),
        Err(e) => return Err(format!("cannot read {}: {e}", file.display())),
    };
    let value: serde_json::Value =
        serde_json::from_str(&text).map_err(|e| format!("cannot parse {}: {e}", file.display()))?;
    let mut out = std::collections::HashSet::new();
    fn walk(v: &serde_json::Value, out: &mut std::collections::HashSet<PathBuf>) {
        match v {
            serde_json::Value::Object(map) => {
                for (k, v) in map {
                    match (k.as_str(), v.as_str()) {
                        ("worktree_base", Some(p)) => {
                            out.insert(PathBuf::from(p));
                        }
                        _ => walk(v, out),
                    }
                }
            }
            serde_json::Value::Array(items) => items.iter().for_each(|v| walk(v, out)),
            _ => {}
        }
    }
    walk(&value, &mut out);
    Ok(out)
}

/// The clones `nanosb gc` may collect under `clones_root`
/// (`<clones_root>/<project hash>/<id>`): every clone dir no `referenced`
/// path (a saved session's or a desktop pane's clone) is inside or above,
/// without those the user chose to keep ([`sandbox::project::keep_clone`]).
pub fn gc_clone_candidates(
    clones_root: &Path,
    referenced: &std::collections::HashSet<PathBuf>,
) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let Ok(projects) = std::fs::read_dir(clones_root) else {
        return out;
    };
    for project in projects.flatten().map(|e| e.path()).filter(|p| p.is_dir()) {
        let Ok(clones) = sandbox::project::clones_in(&project) else {
            continue;
        };
        for clone in clones {
            if sandbox::project::is_kept_clone(&clone) {
                continue;
            }
            // (The home may have been written another way when it was saved.)
            let real = clone.canonicalize().unwrap_or_else(|_| clone.clone());
            let names = |r: &PathBuf| {
                let at = r.canonicalize().unwrap_or_else(|_| r.clone());
                r.starts_with(&clone) || clone.starts_with(r) || at.starts_with(&real)
            };
            if !referenced.iter().any(names) {
                out.push(clone);
            }
        }
    }
    out.sort();
    out
}

/// Save and remove one clone `nanosb gc` collects, as a teardown does
/// ([`sandbox::project::save_leftover_clone`]: its project from the
/// clone's verified `origin`, its branch from the sandbox configs naming
/// it, `configs`). `Err` (the clone kept) when its project cannot be
/// found or anything in it could not be saved. Its project-hash directory
/// is removed once empty. Kept too while a sandbox under `root`, also a stopped
/// one, works in it ([`crate::agent::end_clone`]).
pub fn gc_save_clone(root: &Path, clone: &Path, configs: &[String]) -> Result<Vec<String>, String> {
    use crate::agent::{end_clone, CloneEnd, Own};
    if let Some(why) = crate::clone_ops::still_wanted(clone, false) {
        return Err(format!("{} was kept: {why}", clone.display()));
    }
    let source = sandbox::project::leftover_clone_project(clone).ok_or_else(|| {
        format!(
            "{} was kept: its project repository could not be found",
            clone.display()
        )
    })?;
    let project = sandbox::ProjectMount::detect(&source)?;
    let branch = crate::clone_ops::leftover_branch(configs, clone);
    let notes = match end_clone(&root.join("sandboxes"), Own::Nobody, clone, || {
        sandbox::project::save_leftover_clone(&project, clone, branch.as_deref())
    })? {
        CloneEnd::Saved(notes) => notes,
        CloneEnd::Shared(shared) => return Err(shared.kept()),
    };
    if let Some(parent) = clone.parent() {
        sandbox::project::drop_empty_clones_dir(parent);
    }
    Ok(notes)
}

/// Remove each dir `gc_scan` found under `root`, reporting every result: a dir that
/// could not be removed is never counted as removed. One that was started since
/// the scan is not removed.
pub fn gc_remove(root: &Path, dirs: &[PathBuf]) -> Vec<(PathBuf, std::io::Result<()>)> {
    let sandboxes = root.join("sandboxes");
    dirs.iter()
        .map(|d| (d.clone(), gc_remove_one(&sandboxes, d)))
        .collect()
}

fn gc_remove_one(sandboxes: &Path, dir: &Path) -> std::io::Result<()> {
    let held = crate::starting::hold(dir, Duration::from_millis(200))?;
    held.remove(sandboxes).map(|_kept_log| ())
}

/// `/gc`'s scan under one state `root`: every `<root>/sandboxes/<name>`
/// directory gc may collect — liveness ([`gc_may_be_live`]) is checked in
/// that same directory (its `control.sock` / `state.json`), never under
/// another root — and the number of clone trees. Callers pass
/// [`crate::supervisor::nanosb_home`] (the TUI, the desktop and
/// `nanosb gc` alike).
pub fn gc_scan(root: &Path) -> GcScan {
    gc_scan_at(root, SystemTime::now())
}

/// [`gc_scan`] as of `now` (the socket grace is measured against it).
pub fn gc_scan_at(root: &Path, now: SystemTime) -> GcScan {
    gc_scan_with(root, |dir| gc_may_be_live(dir, now))
}

/// [`gc_scan`] with the liveness check injected; `is_running` gets the
/// directory under `root`. Sorted.
pub fn gc_scan_with(root: &Path, is_running: impl Fn(&Path) -> bool) -> GcScan {
    let (mut dead_dirs, mut kept) = (Vec::new(), Vec::new());
    if let Ok(entries) = std::fs::read_dir(root.join("sandboxes")) {
        for e in entries.flatten() {
            let dir = e.path();
            if dir.is_dir() && !is_running(&dir) {
                match crate::deploy::kept_work(&dir) {
                    Some(_) => kept.push(dir),
                    None => dead_dirs.push(dir),
                }
            }
        }
    }
    dead_dirs.sort();
    kept.sort();
    let clone_trees = std::fs::read_dir(root.join("clones")).map_or(0, |entries| {
        entries.flatten().filter(|e| e.path().is_dir()).count()
    });
    GcScan {
        dead_dirs,
        kept,
        clone_trees,
    }
}

/// `/gc`'s summary line.
pub fn gc_message(dead_dirs: usize, clone_trees: usize, dry_run: bool) -> String {
    format!(
        "gc: {} dead supervisor dir(s) {}; {} clone tree(s) present \
         (use `nanosb gc` for reference-aware clone cleanup).",
        dead_dirs,
        if dry_run { "found" } else { "removed" },
        clone_trees
    )
}

/// What every gc says of the stopped sandboxes it keeps for their work
/// ([`GcScan::kept`]), if any.
pub fn kept_line(kept: &[PathBuf]) -> Option<String> {
    let names: Vec<String> = kept
        .iter()
        .filter_map(|d| d.file_name())
        .map(|n| n.to_string_lossy().into_owned())
        .collect();
    (!names.is_empty()).then(|| {
        format!(
            "Kept {} stopped sandbox(es) whose disk may have work their project lacks: {}. `nanosb rm <name>` says what was saved of each; `nanosb rm --discard-unsaved <name>` removes it anyway.",
            names.len(),
            names.join(", ")
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn git(dir: &Path, args: &[&str]) -> String {
        let out = std::process::Command::new("git")
            .args(["-c", "user.email=t@t", "-c", "user.name=t"])
            .args(args)
            .current_dir(dir)
            .output()
            .unwrap();
        assert!(out.status.success(), "git {args:?}: {out:?}");
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    }

    #[test]
    fn desktop_clones_reads_every_pane_clone_and_fails_closed() {
        let home = tempfile::tempdir().unwrap();
        assert!(desktop_clones(home.path()).unwrap().is_empty());
        let dir = home.path().join("desktop");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("workspace.json"),
            r#"{"version":1,"panes":[{"id":1,"clone":{"worktree_base":"/c/a"}},{"id":2,"clone":null}]}"#,
        )
        .unwrap();
        assert_eq!(
            desktop_clones(home.path()).unwrap(),
            [PathBuf::from("/c/a")].into()
        );
        std::fs::write(dir.join("workspace.json"), "{not json").unwrap();
        assert!(desktop_clones(home.path()).is_err());
    }

    /// `nanosb gc`'s clone step: a referenced clone (a desktop pane's) is
    /// not a candidate; an unreferenced one is saved where its sandbox's
    /// `nanosb.branch` label says (`refs/nanosb/<branch>`, which a recreate
    /// resumes) before it is removed; one whose `origin` was pointed at
    /// another repository is kept (never fetched into that repository).
    #[test]
    fn kept_damaged_disks_are_named() {
        let root = tempfile::tempdir().unwrap();
        let sandbox = root.path().join("sandboxes/web");
        std::fs::create_dir_all(&sandbox).unwrap();
        std::fs::write(sandbox.join("rw.ext4"), vec![1; 100_000]).unwrap();
        let labels = |u: &[(&'static str, u64)]| u.iter().map(|x| x.0).collect::<Vec<_>>();
        let before = usage(root.path());
        assert_eq!(labels(&before), ["sandboxes"]);
        std::fs::write(sandbox.join("rw-damaged-2.ext4"), vec![1; 50_000]).unwrap();
        let after = usage(root.path());
        assert_eq!(labels(&after), ["sandboxes", KEPT_DISKS]);
        assert_eq!(after[0], before[0]);
        assert!(after[1].1 >= 50_000);
        let shown = usage_lines(&after).join("\n");
        assert!(shown.contains("rw-damaged.ext4"), "{shown}");
    }

    #[test]
    fn gc_saves_each_unreferenced_clone_before_removing_it() {
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("app");
        std::fs::create_dir(&src).unwrap();
        git(&src, &["init", "-q", "-b", "main"]);
        std::fs::write(src.join("README"), "hi").unwrap();
        git(&src, &["add", "."]);
        git(&src, &["commit", "-qm", "init"]);
        let src = src.canonicalize().unwrap();
        let hash = sandbox::project::clones_dir(&src)
            .file_name()
            .unwrap()
            .to_owned();
        let clones_root = tmp.path().join("clones");
        let project_dir = clones_root.join(&hash);
        let clone_of = |id: &str, branch: &str| {
            let mut pm = sandbox::ProjectMount::detect(&src).unwrap();
            pm.setup_in(
                &project_dir,
                id,
                &sandbox::BranchStrategy::Named(branch.into()),
            )
            .unwrap()
        };
        let left = clone_of("gcid0001", "feature/q");
        std::fs::write(left.join("w.txt"), "w").unwrap();
        let held = clone_of("gcid0002", "feature/r");
        let tampered = clone_of("gcid0003", "feature/s");
        let elsewhere = tmp.path().join("elsewhere");
        std::fs::create_dir(&elsewhere).unwrap();
        git(&elsewhere, &["init", "-q", "-b", "main"]);
        git(
            &tampered,
            &[
                "remote",
                "set-url",
                "origin",
                &elsewhere.display().to_string(),
            ],
        );
        // Saved as JSON, as a supervisor writes it (a Windows path's
        // backslashes are escaped).
        let configs = vec![format!(
            r#"{}{{"deploy":1}}"#,
            serde_json::json!({
                "labels": {"nanosb.branch": "feature/q"},
                "mounts": [format!("{}:/w", left.display())],
            })
        )];

        // As an earlier version left it: only `origin` says what it is of.
        std::fs::remove_file(project_dir.join(".source")).unwrap();

        let referenced = [held.clone()].into();
        let candidates = gc_clone_candidates(&clones_root, &referenced);
        assert_eq!(candidates, vec![left.clone(), tampered.clone()]);

        // A sandbox that was made of it meanwhile, stopped.
        let fork = tmp.path().join("sandboxes/fork");
        std::fs::create_dir_all(&fork).unwrap();
        let config = serde_json::json!({ "mounts": [{ "host_path": left }] });
        std::fs::write(fork.join("config.json"), config.to_string()).unwrap();
        let why = gc_save_clone(tmp.path(), &left, &configs).unwrap_err();
        assert!(why.contains("'fork' works in it") && left.exists(), "{why}");
        std::fs::remove_dir_all(&fork).unwrap();

        // A session that may name it is being copied into this home.
        let hash = project_dir.file_name().unwrap().to_string_lossy();
        let lock = clones_root.join(format!(".import-{hash}.lock"));
        let held_lock = nanosb_platform::sys::lock_exclusive(&lock).unwrap();
        let why = gc_save_clone(tmp.path(), &left, &configs).unwrap_err();
        assert!(why.contains("being copied") && left.exists(), "{why}");
        // Of one that the user names, too.
        assert!(crate::clone_ops::still_wanted(&left, true).is_some());
        drop(held_lock);
        // (A program that another test starts has the lock too, until it runs.)
        let until = std::time::Instant::now() + Duration::from_secs(10);
        while crate::clone_ops::still_wanted(&left, true).is_some() {
            assert!(std::time::Instant::now() < until, "it is still locked");
            std::thread::sleep(Duration::from_millis(10));
        }

        assert_eq!(
            gc_save_clone(tmp.path(), &left, &configs).unwrap(),
            Vec::<String>::new()
        );
        git(&src, &["cat-file", "-e", "refs/nanosb/feature/q:w.txt"]);
        assert!(!left.exists());

        let why = gc_save_clone(tmp.path(), &tampered, &configs).unwrap_err();
        assert!(
            why.contains("its project repository could not be found"),
            "{why}"
        );
        assert!(tampered.exists() && held.exists());
        assert!(project_dir.exists(), "not empty: kept");
    }

    #[cfg(unix)]
    #[test]
    fn dir_size_counts_allocated_bytes_of_sparse_files() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("sub")).unwrap();
        // 20 GiB apparent, nothing written: must not count.
        std::fs::File::create(dir.path().join("docker-data.img"))
            .unwrap()
            .set_len(20 * 1024 * 1024 * 1024)
            .unwrap();
        std::fs::write(dir.path().join("sub/real"), vec![1u8; 64 * 1024]).unwrap();
        let size = dir_size(dir.path());
        assert!(size >= 64 * 1024, "{size}");
        assert!(size < 1024 * 1024 * 1024, "{size}");
    }

    #[test]
    fn usage_reports_existing_state_dirs_only() {
        let root = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(root.path().join("clones/a")).unwrap();
        std::fs::write(root.path().join("clones/a/f"), vec![1u8; 2048]).unwrap();
        std::fs::create_dir_all(root.path().join("images")).unwrap();
        let u = usage(root.path());
        let f = std::fs::metadata(root.path().join("clones/a/f")).unwrap();
        let on_disk = allocated_size(&f);
        assert!(on_disk >= 2048, "{on_disk}");
        assert_eq!(u, vec![("clones", on_disk), ("images", 0)]);
        assert_eq!(
            usage_lines(&[("clones", 2048), ("images", 0)]),
            vec![
                "nanosb state disk usage:".to_string(),
                "  clones     2.0 KiB".to_string(),
                "  images     0.0 B".to_string(),
            ]
        );
        assert_eq!(human_size(3 * 1024 * 1024), "3.0 MiB");
    }

    #[test]
    fn gc_scan_lists_dead_supervisor_dirs() {
        let root = tempfile::tempdir().unwrap();
        for d in ["sandboxes/live", "sandboxes/dead", "clones/x", "clones/y"] {
            std::fs::create_dir_all(root.path().join(d)).unwrap();
        }
        std::fs::write(root.path().join("sandboxes/stray-file"), "").unwrap();
        let scan = gc_scan_with(root.path(), |d| d.ends_with("live"));
        assert_eq!(scan.dead_dirs, vec![root.path().join("sandboxes/dead")]);
        assert_eq!(scan.clone_trees, 2);
        assert_eq!(
            gc_message(1, 2, true),
            "gc: 1 dead supervisor dir(s) found; 2 clone tree(s) present (use `nanosb gc` for reference-aware clone cleanup)."
        );
        // A missing root scans as empty.
        assert_eq!(gc_scan(&root.path().join("nope")), GcScan::default());
    }

    /// Liveness is read under the scanned root: a sandbox whose control
    /// socket listens there is kept, a stopped one is listed — whatever
    /// `NANOSB_HOME` / `HOME` say (no env is read).
    #[test]
    fn gc_scan_checks_liveness_under_the_scanned_root() {
        let root = tempfile::tempdir().unwrap();
        let live = root.path().join("sandboxes/live");
        let stopped = root.path().join("sandboxes/stopped");
        std::fs::create_dir_all(&live).unwrap();
        std::fs::create_dir_all(&stopped).unwrap();
        let _listener =
            nanosb_platform::local::LocalListener::bind(&live.join("control.sock")).unwrap();
        std::fs::write(
            stopped.join("state.json"),
            r#"{"sandbox_name":"stopped","state":"stopped","pid":null,"exit_code":0,"started_at":"0","config_hash":"","supervisor_pid":null}"#,
        )
        .unwrap();
        let scan = gc_scan(root.path());
        assert_eq!(scan.dead_dirs, vec![stopped]);
    }

    const STOPPED: &str = r#"{"sandbox_name":"s","state":"stopped","pid":null,"exit_code":0,"started_at":"0","config_hash":"","supervisor_pid":null}"#;

    fn sandbox_dir(root: &Path, name: &str, state: Option<&str>) -> PathBuf {
        let dir = root.join("sandboxes").join(name);
        std::fs::create_dir_all(&dir).unwrap();
        if let Some(state) = state {
            std::fs::write(dir.join("state.json"), state).unwrap();
        }
        dir
    }

    /// No `state.json` in a young dir (a supervisor still starting): kept.
    #[test]
    fn gc_skips_dir_without_state() {
        let root = tempfile::tempdir().unwrap();
        let dir = sandbox_dir(root.path(), "fresh", None);
        assert!(gc_may_be_live(&dir, SystemTime::now()));
        assert!(gc_scan(root.path()).dead_dirs.is_empty());
    }

    /// An unreadable or unparseable `state.json` is not evidence either.
    #[test]
    fn gc_skips_unparseable_state() {
        let root = tempfile::tempdir().unwrap();
        sandbox_dir(root.path(), "garbled", Some("{not json"));
        sandbox_dir(root.path(), "unknown", Some(r#"{"state":"stopped"}"#));
        // A directory where state.json should be cannot be read.
        let unreadable = sandbox_dir(root.path(), "unreadable", None);
        std::fs::create_dir(unreadable.join("state.json")).unwrap();
        assert!(gc_scan(root.path()).dead_dirs.is_empty());
    }

    /// A young non-terminal state is kept (a supervisor may be starting);
    /// see the crashed-supervisor tests for when an old one is collected.
    #[test]
    fn gc_skips_non_terminal_state() {
        let root = tempfile::tempdir().unwrap();
        for state in ["starting", "running"] {
            sandbox_dir(
                root.path(),
                state,
                Some(&STOPPED.replace("\"stopped\"", &format!("\"{state}\""))),
            );
        }
        assert!(gc_scan(root.path()).dead_dirs.is_empty());
    }

    /// A `control.sock` that does not answer (a supervisor starting or
    /// busy) keeps a young dir; past [`SOCKET_GRACE`] a terminal state with
    /// a dead socket is collectable.
    #[test]
    fn gc_skips_young_dir_with_socket_file() {
        let root = tempfile::tempdir().unwrap();
        let dir = sandbox_dir(root.path(), "busy", Some(STOPPED));
        std::fs::write(dir.join("control.sock"), "").unwrap();
        let now = SystemTime::now();
        assert!(gc_may_be_live(&dir, now));
        assert!(gc_scan(root.path()).dead_dirs.is_empty());
        let later = now + SOCKET_GRACE + Duration::from_secs(60);
        assert!(!gc_may_be_live(&dir, later));
        assert_eq!(gc_scan_at(root.path(), later).dead_dirs, vec![dir]);
    }

    /// Positive evidence: a parseable terminal `state.json` (stopped or
    /// error) and no answering control socket.
    #[test]
    fn gc_collects_stopped_with_state() {
        let root = tempfile::tempdir().unwrap();
        let stopped = sandbox_dir(root.path(), "a-stopped", Some(STOPPED));
        let error = sandbox_dir(
            root.path(),
            "b-error",
            Some(&STOPPED.replace("\"stopped\"", "\"error\"")),
        );
        assert_eq!(gc_scan(root.path()).dead_dirs, vec![stopped, error]);
    }

    /// A stopped sandbox that is being started again keeps the last run's state
    /// until its new supervisor writes: while its start is claimed, and from
    /// the admission until that supervisor took over.
    #[test]
    fn gc_keeps_a_stopped_sandbox_that_is_being_started_again() {
        let root = tempfile::tempdir().unwrap();
        let dir = sandbox_dir(root.path(), "again", Some(STOPPED));
        let claim = crate::starting::claim(&dir).unwrap();
        assert!(gc_may_be_live(&dir, later()), "however long it takes");
        drop(claim);
        assert!(crate::starting::tests::given_up(&dir));
        assert!(!gc_may_be_live(&dir, SystemTime::now()));
        std::fs::write(dir.join(".reserving"), "512 1").unwrap();
        assert!(gc_may_be_live(&dir, SystemTime::now()));
        assert!(gc_scan(root.path()).dead_dirs.is_empty());
        assert!(!gc_may_be_live(&dir, later()), "a start that was cut short");
    }

    /// Only "no such file" means there is no `control.sock`: any other
    /// `lstat` error (permissions, I/O) cannot rule a supervisor out.
    #[test]
    fn gc_socket_lstat_error_is_not_absence() {
        use std::io::{Error, ErrorKind};
        assert!(matches!(
            socket_file(Err(Error::from(ErrorKind::NotFound))),
            Ok(None)
        ));
        assert!(matches!(
            socket_file(Err(Error::from(ErrorKind::PermissionDenied))),
            Err(())
        ));
        assert!(matches!(socket_file(Err(Error::other("io"))), Err(())));
        let root = tempfile::tempdir().unwrap();
        let f = root.path().join("f");
        std::fs::write(&f, "").unwrap();
        assert!(matches!(
            socket_file(std::fs::symlink_metadata(&f)),
            Ok(Some(_))
        ));
    }

    /// A dir that cannot be removed is reported, not counted as removed.
    /// (Unix permissions make a dir unremovable; Windows has no mode bits.)
    #[cfg(unix)]
    /// A stopped sandbox whose work is not all in its project is kept, and
    /// named.
    #[test]
    fn gc_keeps_a_sandbox_with_unsaved_work() {
        let root = tempfile::tempdir().unwrap();
        let done = sandbox_dir(root.path(), "done", Some(STOPPED));
        let held = sandbox_dir(root.path(), "held", Some(STOPPED));
        crate::deploy::record_work(&held, "t", Err(("no progress for 20 s".into(), false)))
            .unwrap();
        let scan = gc_scan_with(root.path(), |_| false);
        assert_eq!(scan.dead_dirs, [done]);
        assert_eq!(scan.kept, [held]);
        let line = kept_line(&scan.kept).unwrap();
        assert!(
            line.starts_with(
                "Kept 1 stopped sandbox(es) whose disk may have work their project lacks: held."
            ),
            "{line}"
        );
        assert!(kept_line(&[]).is_none());
    }

    /// Unix: a folder that can't be written to holds the one that fails
    /// (Windows' own test below holds a file open instead).
    #[cfg(unix)]
    #[test]
    fn gc_remove_reports_each_failure() {
        let root = tempfile::tempdir().unwrap();
        let ok = sandbox_dir(root.path(), "ok", Some(STOPPED));
        let locked_parent = root.path().join("locked");
        let stuck = locked_parent.join("stuck");
        std::fs::create_dir_all(&stuck).unwrap();
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&locked_parent, std::fs::Permissions::from_mode(0o555)).unwrap();
        let results = gc_remove(root.path(), &[ok.clone(), stuck.clone()]);
        std::fs::set_permissions(&locked_parent, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(results.len(), 2);
        assert_eq!(results[0].0, ok);
        assert!(results[0].1.is_ok());
        assert!(!ok.exists());
        // root ignores directory permissions: nothing to observe there.
        if unsafe { libc::geteuid() } != 0 {
            assert_eq!(results[1].0, stuck);
            assert!(results[1].1.is_err(), "{:?}", results[1].1);
            assert!(stuck.is_dir());
        }
    }

    /// Windows: a file in it held open without sharing its deletion makes the
    /// removal of that one fail; the other goes, and each is reported.
    #[cfg(windows)]
    #[test]
    fn gc_remove_reports_each_failure() {
        use std::os::windows::fs::OpenOptionsExt;
        let root = tempfile::tempdir().unwrap();
        let ok = sandbox_dir(root.path(), "ok", Some(STOPPED));
        let stuck = sandbox_dir(root.path(), "stuck", Some(STOPPED));
        let held = std::fs::OpenOptions::new()
            .read(true)
            .share_mode(0)
            .open(stuck.join("state.json"))
            .unwrap();
        let results = gc_remove(root.path(), &[ok.clone(), stuck.clone()]);
        drop(held);
        assert_eq!(results.len(), 2);
        assert_eq!(results[0].0, ok);
        assert!(results[0].1.is_ok());
        assert!(!ok.exists());
        assert_eq!(results[1].0, stuck);
        assert!(results[1].1.is_err(), "{:?}", results[1].1);
        assert!(stuck.join("state.json").exists());
    }

    /// Facts for the crashed-supervisor rules.
    struct Facts {
        pid: Option<bool>,
        boot: Option<SystemTime>,
    }

    impl HostFacts for Facts {
        fn pid_alive(&self, _pid: i32) -> Option<bool> {
            self.pid
        }
        fn boot_time(&self) -> Option<SystemTime> {
            self.boot
        }
    }

    fn running_state(started_at: &str, pid: Option<i32>) -> String {
        serde_json::json!({
            "sandbox_name": "s", "state": "running", "pid": null, "exit_code": null,
            "started_at": started_at, "config_hash": "", "supervisor_pid": pid,
        })
        .to_string()
    }

    fn later() -> SystemTime {
        SystemTime::now() + SOCKET_GRACE + Duration::from_secs(60)
    }

    const LONG_AGO: &str = "2020-01-01T00:00:00+00:00";

    /// A crashed supervisor (non-terminal state, PID gone) is collected
    /// once its dir is past the grace period; never while young.
    #[test]
    fn gc_collects_crashed_supervisor_with_dead_pid_after_grace() {
        let root = tempfile::tempdir().unwrap();
        let dir = sandbox_dir(
            root.path(),
            "crashed",
            Some(&running_state("now", Some(4242))),
        );
        let dead = Facts {
            pid: Some(false),
            boot: None,
        };
        assert!(gc_may_be_live_with(&dir, SystemTime::now(), &dead));
        assert!(!gc_may_be_live_with(&dir, later(), &dead));
        // A stale socket file must be past the grace too.
        std::fs::write(dir.join("control.sock"), "").unwrap();
        assert!(!gc_may_be_live_with(&dir, later(), &dead));
    }

    /// Same boot, PID still exists (or cannot be told), or no PID: kept.
    #[test]
    fn gc_keeps_crashed_state_unless_pid_provably_dead() {
        let root = tempfile::tempdir().unwrap();
        let boot = Some(SystemTime::UNIX_EPOCH + Duration::from_secs(1_500_000_000));
        let started = "2025-01-01T00:00:00+00:00"; // after `boot`
        let dir = sandbox_dir(root.path(), "s", Some(&running_state(started, Some(4242))));
        for pid in [Some(true), None] {
            assert!(gc_may_be_live_with(&dir, later(), &Facts { pid, boot }));
        }
        let nopid = sandbox_dir(root.path(), "nopid", Some(&running_state(started, None)));
        let dead = Facts {
            pid: Some(false),
            boot,
        };
        assert!(gc_may_be_live_with(&nopid, later(), &dead));
        // An unparseable started_at with a live PID: kept.
        let garbled = sandbox_dir(root.path(), "g", Some(&running_state("???", Some(4242))));
        assert!(gc_may_be_live_with(
            &garbled,
            later(),
            &Facts {
                pid: Some(true),
                boot
            }
        ));
    }

    /// PID reuse: a supervisor started before the last boot is dead even if
    /// some process now has its PID.
    #[test]
    fn gc_boot_time_defeats_pid_reuse() {
        let root = tempfile::tempdir().unwrap();
        let dir = sandbox_dir(root.path(), "s", Some(&running_state(LONG_AGO, Some(1))));
        let reused = Facts {
            pid: Some(true),
            boot: Some(SystemTime::now() - Duration::from_secs(3600)),
        };
        assert!(!gc_may_be_live_with(&dir, later(), &reused));
        // Unknown boot time: fall back to the PID, which exists.
        let unknown = Facts {
            pid: Some(true),
            boot: None,
        };
        assert!(gc_may_be_live_with(&dir, later(), &unknown));
        // Still within the grace: kept whatever the boot time says.
        assert!(gc_may_be_live_with(&dir, SystemTime::now(), &reused));
    }

    /// No state.json (a create that failed or was rejected): collected once
    /// old, unless a socket file or a fresh admission marker says otherwise.
    #[test]
    fn gc_collects_never_started_dir_after_grace() {
        let root = tempfile::tempdir().unwrap();
        let facts = Facts {
            pid: Some(true),
            boot: None,
        };
        let dir = sandbox_dir(root.path(), "rejected", None);
        std::fs::write(dir.join("config.json"), "{}").unwrap();
        assert!(gc_may_be_live_with(&dir, SystemTime::now(), &facts));
        assert!(!gc_may_be_live_with(&dir, later(), &facts));

        let with_sock = sandbox_dir(root.path(), "sock", None);
        std::fs::write(with_sock.join("control.sock"), "").unwrap();
        assert!(gc_may_be_live_with(&with_sock, later(), &facts));

        let reserving = sandbox_dir(root.path(), "reserving", None);
        let marker = std::fs::File::create(reserving.join(".reserving")).unwrap();
        // Make the marker young as of `later()`.
        marker
            .set_modified(SystemTime::now() + SOCKET_GRACE)
            .unwrap();
        assert!(gc_may_be_live_with(&reserving, later(), &facts));
        marker.set_modified(SystemTime::now()).unwrap();
        assert!(!gc_may_be_live_with(&reserving, later(), &facts));

        // Unparseable state stays kept however old.
        let garbled = sandbox_dir(root.path(), "garbled", Some("{not json"));
        assert!(gc_may_be_live_with(&garbled, later(), &facts));
    }

    #[test]
    fn boot_time_is_read() {
        assert_eq!(
            parse_proc_stat_btime("cpu 1 2 3\nbtime 1700000000\nprocesses 9\n"),
            Some(SystemTime::UNIX_EPOCH + Duration::from_secs(1_700_000_000))
        );
        assert_eq!(parse_proc_stat_btime("cpu 1\n"), None);
        if cfg!(any(target_os = "macos", target_os = "linux")) {
            let boot = host_boot_time().expect("boot time");
            assert!(boot < SystemTime::now());
        }
        // This process is alive; PID 0 is not a process we can probe.
        assert_eq!(SystemFacts.pid_alive(std::process::id() as i32), Some(true));
        assert_eq!(SystemFacts.pid_alive(0), None);
    }

    /// A terminal state whose control socket still answers is kept.
    #[test]
    fn gc_skips_stopped_state_with_a_listening_socket() {
        let root = tempfile::tempdir().unwrap();
        let dir = sandbox_dir(root.path(), "s", Some(STOPPED));
        let _l = nanosb_platform::local::LocalListener::bind(&dir.join("control.sock")).unwrap();
        let later = SystemTime::now() + SOCKET_GRACE * 2;
        assert!(gc_may_be_live(&dir, later));
    }
}
