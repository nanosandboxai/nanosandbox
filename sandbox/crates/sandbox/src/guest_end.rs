//! When the guests that worked in a clone ended, as their records on the host say.

use std::path::Path;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// What became of the guests that had a clone; of several, what is the largest here.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Guests {
    /// Nobody knows of any.
    Unknown,
    /// The last one ended then.
    Ended(SystemTime),
    /// One still runs, or is being started.
    Run,
}

/// What became of the guests of the sandboxes in the folder `sandboxes` that had `clone`,
/// or the clone that it is in.
pub fn guests_of(sandboxes: &Path, clone: &Path) -> Guests {
    let real = clone.canonicalize().ok();
    let spelled = [Some(clone), real.as_deref()];
    // (A repository of a project with several is two folders below its clone at most.)
    let sought: Vec<String> = spelled
        .into_iter()
        .flatten()
        .flat_map(|clone| clone.ancestors().take(3))
        .map(|path| one_slash(&path.to_string_lossy()))
        .collect();
    let has_it = |dir: &Path| {
        ["config.json", "deploy.json"].iter().any(|file| {
            let text = std::fs::read(dir.join(file)).unwrap_or_default();
            let text = one_slash(&String::from_utf8_lossy(&text));
            sought.iter().any(|path| {
                let found = text.match_indices(path.as_str());
                // The whole text of a value.
                found.into_iter().any(|(at, _)| {
                    let rest = text[at + path.len()..].trim_start_matches('/');
                    rest.starts_with('"')
                })
            })
        })
    };
    let dirs = std::fs::read_dir(sandboxes).into_iter().flatten().flatten();
    dirs.map(|entry| entry.path())
        .filter(|dir| has_it(dir))
        .map(|dir| guest_of(&dir))
        .max()
        .unwrap_or(Guests::Unknown)
}

/// What became of the guest of the sandbox in the folder `dir`. Nobody wrote the end down
/// of one whose supervisor was killed: it lived until its last word at least.
pub fn guest_of(dir: &Path) -> Guests {
    let state = std::fs::read(dir.join("state.json")).unwrap_or_default();
    let state: serde_json::Value = serde_json::from_slice(&state).unwrap_or_default();
    let active = matches!(state["state"].as_str(), Some("running" | "starting"));
    if active && is_supervised(&state) {
        return Guests::Run;
    }
    if let (false, Some(ms)) = (active, state["exited_at_ms"].as_u64()) {
        // (To the end of that millisecond.)
        let end = UNIX_EPOCH.checked_add(Duration::from_millis(ms.saturating_add(1)));
        return end.map_or(Guests::Unknown, Guests::Ended);
    }
    let written = |file: &str| dir.join(file).metadata().and_then(|m| m.modified()).ok();
    let files = ["state.json", "logs/supervisor.log", "logs/console.jsonl"];
    let last = files.into_iter().filter_map(written).max();
    last.map_or(Guests::Unknown, Guests::Ended)
}

/// Whether the supervisor that `state` names still runs. When in doubt it does.
fn is_supervised(state: &serde_json::Value) -> bool {
    use nanosb_platform::process::ProcessHandle;
    let pid = state["supervisor_pid"].as_i64();
    let Some(pid) = pid.and_then(|pid| i32::try_from(pid).ok()) else {
        return false;
    };
    match ProcessHandle::open(pid) {
        Ok(p) => match (state["supervisor_created"].as_u64(), p.creation_stamp()) {
            (Some(recorded), Ok(stamp)) => recorded == stamp,
            _ => true,
        },
        Err(e) => e.kind() != std::io::ErrorKind::NotFound,
    }
}

/// `text` with one `/` for each run of `/` and `\`: a path on Windows has more of them
/// the deeper the JSON is that it is in.
fn one_slash(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '/' | '\\' if out.ends_with('/') => {}
            '/' | '\\' => out.push('/'),
            c => out.push(c),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn the_last_end_of_those_that_had_the_clone() {
        let tmp = tempfile::tempdir().unwrap();
        let clone = tmp.path().join("clones/app-1/ab12cd34");
        std::fs::create_dir_all(clone.join("api")).unwrap();
        let root = tmp.path().join("sandboxes");
        let sandbox = |name: &str, host_path: &Path, end: Option<u64>| {
            let dir = root.join(name);
            std::fs::create_dir_all(&dir).unwrap();
            let config = json!({ "mounts": [{ "host_path": host_path }] }).to_string();
            let deploy = json!({ "config_json": config }).to_string();
            std::fs::write(dir.join("deploy.json"), deploy).unwrap();
            let state = json!({ "exited_at_ms": end }).to_string();
            std::fs::write(dir.join("state.json"), state).unwrap();
        };
        assert_eq!(guests_of(&root, &clone), Guests::Unknown);
        sandbox("other", &clone.with_file_name("ab12cd345"), Some(9_000));
        sandbox("above", &clone.join("api"), Some(9_000));
        assert_eq!(guests_of(&root, &clone), Guests::Unknown);
        sandbox("one", &clone, Some(5_000));
        sandbox("fork", &clone, Some(7_000));
        let at = |ms: u64| Guests::Ended(UNIX_EPOCH + Duration::from_millis(ms + 1));
        assert_eq!(guests_of(&root, &clone), at(7_000));
        assert_eq!(guests_of(&root, &clone.join("api")), at(9_000));
        // Killed: at its last word.
        sandbox("one", &clone, None);
        let written = |name: &str| {
            let state = root.join(name).join("state.json").metadata().unwrap();
            Guests::Ended(state.modified().unwrap())
        };
        assert_eq!(guests_of(&root, &clone), written("one"));

        // One that runs, or starts, has not ended, whatever its files say.
        let own = std::process::id();
        let state = |state: &str, pid: u32, created: Option<u64>| {
            let state = json!({
                "state": state, "supervisor_pid": pid, "supervisor_created": created,
                "exited_at_ms": null,
            });
            std::fs::write(root.join("fork/state.json"), state.to_string()).unwrap();
            guests_of(&root, &clone)
        };
        assert_eq!(state("running", own, None), Guests::Run);
        assert_eq!(state("starting", own, None), Guests::Run);
        assert_eq!(state("stopped", own, None), written("fork"));
        // Its supervisor was killed, and the pid is another process's by now.
        assert_eq!(state("running", own, Some(1)), written("fork"));
        assert_eq!(state("running", 999_999_999, None), written("fork"));
    }

    #[test]
    fn a_path_of_windows_is_found_at_any_depth() {
        for text in [r"C:\\a\\b", r"C:\\\\a\\\\b", r"C:\a\b", "C:/a/b"] {
            assert_eq!(one_slash(text), "C:/a/b");
        }
    }
}
