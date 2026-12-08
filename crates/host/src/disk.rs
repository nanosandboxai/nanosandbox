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

/// Sum the byte size of a directory tree (best-effort).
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
                    total += meta.len();
                }
            }
        }
    }
    total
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

/// `/disk`: `(label, bytes)` for each of [`DISK_DIRS`] that exists under
/// `root`.
pub fn usage(root: &Path) -> Vec<(&'static str, u64)> {
    DISK_DIRS
        .iter()
        .filter_map(|(label, sub)| {
            let p = root.join(sub);
            p.exists().then(|| (*label, dir_size(&p)))
        })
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
    lines
}

/// What `/gc` found under the state root.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct GcScan {
    /// `<root>/sandboxes/<name>` directories proven stopped
    /// ([`gc_may_be_live`] is false).
    pub dead_dirs: Vec<PathBuf>,
    /// Directories under `<root>/clones` (reported, never removed by `/gc`).
    pub clone_trees: usize,
}

/// How long a `control.sock` that does not answer still protects its
/// sandbox dir: a supervisor may be starting, or briefly too busy to accept.
pub const SOCKET_GRACE: Duration = Duration::from_secs(10 * 60);

/// Whether gc must treat the sandbox dir `dir` as live (never collect it).
/// Fail-safe: a dir is collectable only with positive evidence that its
/// supervisor stopped — a readable, parseable `state.json` in a terminal
/// state (`stopped` / `error`) and no answering `control.sock`. It is kept
/// when ANY of:
///
/// - `control.sock` answers (or a non-terminal state's owner PID is alive,
///   see [`SupervisorClient::is_running`](crate::supervisor::client::SupervisorClient::is_running));
/// - `state.json` is missing, unreadable or unparseable;
/// - `state.json` says a non-terminal state (`starting` / `running`) — the
///   supervisor's own reconcile turns a stale one terminal;
/// - `control.sock` exists, even if it does not answer, and the dir (or the
///   socket) changed less than [`SOCKET_GRACE`] before `now`. An age that
///   cannot be read counts as young;
/// - whether `control.sock` exists cannot be told (an `lstat` error other
///   than "not found").
pub fn gc_may_be_live(dir: &Path, now: SystemTime) -> bool {
    let client = crate::supervisor::client::SupervisorClient::at(dir.to_path_buf());
    if client.is_running() {
        return true;
    }
    match client.read_state() {
        Some(state) if !state.state.is_active() => {}
        // Missing, unreadable, unparseable, or non-terminal.
        _ => return true,
    }
    let sock = client.control_socket_path();
    // `symlink_metadata`: a socket file exists whatever it points at. Only
    // `NotFound` means there is none; any other error may hide a live one.
    let sock_meta = match socket_file(std::fs::symlink_metadata(&sock)) {
        Ok(Some(m)) => m,
        Ok(None) => return false,
        Err(()) => return true,
    };
    let changed = |m: &std::fs::Metadata| m.modified().or_else(|_| m.created()).ok();
    let youngest = [
        std::fs::metadata(dir).ok().as_ref().and_then(changed),
        changed(&sock_meta),
    ];
    if youngest.iter().any(Option::is_none) {
        return true;
    }
    youngest.iter().flatten().any(|t| {
        now.duration_since(*t)
            .map_or(true, |age| age < SOCKET_GRACE)
    })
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

/// Remove each dir `gc_scan` found, reporting every result: a dir that
/// could not be removed is never counted as removed.
pub fn gc_remove(dirs: &[PathBuf]) -> Vec<(PathBuf, std::io::Result<()>)> {
    dirs.iter()
        .map(|d| (d.clone(), std::fs::remove_dir_all(d)))
        .collect()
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
    let mut dead_dirs = Vec::new();
    if let Ok(entries) = std::fs::read_dir(root.join("sandboxes")) {
        for e in entries.flatten() {
            let dir = e.path();
            if dir.is_dir() && !is_running(&dir) {
                dead_dirs.push(dir);
            }
        }
    }
    dead_dirs.sort();
    let clone_trees = std::fs::read_dir(root.join("clones"))
        .map(|entries| entries.flatten().filter(|e| e.path().is_dir()).count())
        .unwrap_or(0);
    GcScan {
        dead_dirs,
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn usage_reports_existing_state_dirs_only() {
        let root = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(root.path().join("clones/a")).unwrap();
        std::fs::write(root.path().join("clones/a/f"), vec![0u8; 2048]).unwrap();
        std::fs::create_dir_all(root.path().join("images")).unwrap();
        let u = usage(root.path());
        assert_eq!(u, vec![("clones", 2048), ("images", 0)]);
        assert_eq!(
            usage_lines(&u),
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
        let _listener = std::os::unix::net::UnixListener::bind(live.join("control.sock")).unwrap();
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

    /// No `state.json` (a supervisor still starting, or a half-written
    /// dir): no evidence it stopped, so it is kept.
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

    /// A non-terminal state is kept even when its owner PID is gone (the
    /// supervisor's own reconcile turns a stale one terminal).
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
    #[test]
    fn gc_remove_reports_each_failure() {
        let root = tempfile::tempdir().unwrap();
        let ok = sandbox_dir(root.path(), "ok", Some(STOPPED));
        let locked_parent = root.path().join("locked");
        let stuck = locked_parent.join("stuck");
        std::fs::create_dir_all(&stuck).unwrap();
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&locked_parent, std::fs::Permissions::from_mode(0o555)).unwrap();
        let results = gc_remove(&[ok.clone(), stuck.clone()]);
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

    /// A terminal state whose control socket still answers is kept.
    #[test]
    fn gc_skips_stopped_state_with_a_listening_socket() {
        let root = tempfile::tempdir().unwrap();
        let dir = sandbox_dir(root.path(), "s", Some(STOPPED));
        let _l = std::os::unix::net::UnixListener::bind(dir.join("control.sock")).unwrap();
        let later = SystemTime::now() + SOCKET_GRACE * 2;
        assert!(gc_may_be_live(&dir, later));
    }
}
