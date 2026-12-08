//! `/disk` and `/gc`: the nanosb state directory's sizes and the dead
//! supervisor directories a gc reclaims. Shared by the TUI and the desktop
//! app; every function takes the state root explicitly (the TUI passes
//! `~/.nanosandbox`, tests a temp dir).

use std::path::{Path, PathBuf};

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
    /// `<root>/sandboxes/<name>` directories whose supervisor is not running.
    pub dead_dirs: Vec<PathBuf>,
    /// Directories under `<root>/clones` (reported, never removed by `/gc`).
    pub clone_trees: usize,
}

/// `/gc`'s scan under one state `root`: every `<root>/sandboxes/<name>`
/// directory whose supervisor is not running — liveness is checked in that
/// same directory (its `control.sock` / `state.json`), never under another
/// root — and the number of clone trees. Callers pass
/// [`crate::supervisor::nanosb_home`] (the TUI and the desktop alike).
pub fn gc_scan(root: &Path) -> GcScan {
    gc_scan_with(root, |dir| {
        crate::supervisor::client::SupervisorClient::at(dir.to_path_buf()).is_running()
    })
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
}
