//! A fork (or a restored snapshot) is a copy of a sandbox's folder, and has to
//! become a sandbox of its own: with its name, its paths, and no run yet.
//!
//! v0.3.0 only copied. Such a folder says that it is its source, and that it runs
//! while that does; started so, it takes the source's exec socket and works in the
//! source's state folders. [`settle`] finds them and makes them their own.

use std::path::{Path, PathBuf};

use crate::supervisor::client::{is_served, SupervisorClient};
use crate::supervisor::{SandboxState, SupervisorState};

/// Let the saved configs in the folder `new_dir`, a copy of the sandbox `old_name`
/// with its folder at `old_dir`, name `new_name` and its own folder (exec socket,
/// state mounts).
pub fn rebind(
    new_dir: &Path,
    old_dir: &Path,
    old_name: &str,
    new_name: &str,
) -> std::io::Result<()> {
    let esc = |p: &Path| {
        let s = serde_json::to_string(&p.to_string_lossy()).unwrap_or_default();
        s.trim_matches('"').to_string()
    };
    // Whole path components: `box` is not the beginning of `box-2`.
    let moved = |text: &str, from: &str, to: &str| {
        let mut out = String::with_capacity(text.len());
        let mut rest = text;
        while let Some(at) = rest.find(from) {
            let after = &rest[at + from.len()..];
            out.push_str(&rest[..at]);
            let ends = after.starts_with(['/', '\\', '"']) || after.is_empty();
            out.push_str(if ends { to } else { from });
            rest = after;
        }
        out + rest
    };
    let (from, to) = (esc(old_dir), esc(new_dir));
    for file in ["deploy.json", "config.json"] {
        let path = new_dir.join(file);
        let text = match std::fs::read_to_string(&path) {
            Ok(text) => text,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => return Err(e),
        };
        // Paths inside the JSON (and inside the JSON strings it embeds).
        let mut text = moved(&text, &from, &to);
        let (from2, to2) = (esc(Path::new(&from)), esc(Path::new(&to)));
        // (The same text where nothing is escaped: once is enough, or a new
        // name that begins with the old one would be named twice.)
        if from2 != from {
            text = moved(&text, &from2, &to2);
        }
        let quoted = |n: &str| format!("\"name\":\"{n}\"");
        let quoted2 = |n: &str| format!("\\\"name\\\":\\\"{n}\\\"");
        text = text
            .replace(&quoted(old_name), &quoted(new_name))
            .replace(&quoted2(old_name), &quoted2(new_name));
        write_whole(&path, text.as_bytes())?;
    }
    Ok(())
}

fn write_whole(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let tmp = path.with_extension(format!("{}.tmp", std::process::id()));
    std::fs::write(&tmp, bytes)?;
    nanosb_platform::fs::replace_file(&tmp, path).inspect_err(|_| {
        let _ = std::fs::remove_file(&tmp);
    })
}

/// Make every folder in `root` that v0.3.0 forked a sandbox of its own, one that is
/// stopped. Every program that lists or starts sandboxes does it first. A folder
/// where that fails is left as it is, with a line on stderr.
pub fn settle(root: &Path) {
    for dir in std::fs::read_dir(root).into_iter().flatten().flatten() {
        let dir = dir.path();
        let Some(source) = copy_of(root, &dir) else {
            continue;
        };
        if let Err(e) = settle_one(root, &dir, &source) {
            eprintln!(
                "warning: {} is a copy of the sandbox '{source}' and could not be made one of its own: {e}",
                dir.display()
            );
        }
    }
}

/// The sandbox that the folder `dir` in `root` is still a copy of: its config names
/// it, and so does its state, or the path of its exec socket when the copy was
/// started since.
fn copy_of(root: &Path, dir: &Path) -> Option<String> {
    let name = dir.file_name()?.to_str()?;
    let config = std::fs::read(dir.join("config.json")).ok()?;
    let config: serde_json::Value = serde_json::from_slice(&config).ok()?;
    let source = config["name"].as_str().filter(|source| *source != name)?;
    let client = SupervisorClient::at(dir.to_path_buf());
    let state = client.read_state();
    let copied = state.is_some_and(|s| s.sandbox_name == source);
    if !copied && saved_folder(dir, source).is_none() {
        return None;
    }
    // The same folder by another spelling of its name (upper case, on macOS).
    let real = |path: &Path| path.canonicalize().ok();
    if real(&root.join(source)).is_some_and(|p| Some(p) == real(dir)) {
        return None;
    }
    // One that runs keeps what it has. (A copied state says what the source does.)
    let runs = match copied {
        true => is_served(&client.control_socket_path()),
        false => client.is_running(),
    };
    (!runs).then(|| source.to_string())
}

fn settle_one(root: &Path, dir: &Path, source: &str) -> std::io::Result<()> {
    let name = dir.file_name().unwrap_or_default().to_string_lossy();
    let copied = SupervisorClient::at(dir.to_path_buf())
        .read_state()
        .filter(|state| state.sandbox_name == source);
    // Before the state goes, which has the source's digest of it.
    crate::boot_env::forked(dir, source)?;
    // As the old version spelled the home, and as this one does.
    let folders = [saved_folder(dir, source), Some(root.join(source))];
    if let Some(state) = copied {
        let started = chrono::DateTime::parse_from_rfc3339(&state.started_at).ok();
        let started = started.and_then(|at| u64::try_from(at.timestamp_millis()).ok());
        let own = SupervisorState {
            sandbox_name: name.to_string(),
            state: SandboxState::Stopped,
            pid: None,
            exit_code: Some(0),
            exited_at_ms: state.exited_at_ms.or(started),
            supervisor_pid: None,
            supervisor_created: None,
            boot: None,
            failure: None,
            workload_ended: false,
            notices: Vec::new(),
            exec_ready: false,
            ending: false,
            ..state
        };
        write_whole(&dir.join("state.json"), &serde_json::to_vec_pretty(&own)?)?;
    }
    // The name goes last: until then the folder is found again. (`config.json` is
    // the last file that is written.)
    for old in folders.into_iter().flatten() {
        rebind(dir, &old, source, &name)?;
    }
    Ok(())
}

/// The folder of the sandbox `source` in the saved path of its exec socket.
fn saved_folder(dir: &Path, source: &str) -> Option<PathBuf> {
    let config = std::fs::read(dir.join("config.json")).ok()?;
    let config: serde_json::Value = serde_json::from_slice(&config).ok()?;
    let folder = Path::new(config["vsock_socket"].as_str()?).parent()?;
    (folder.file_name()? == source).then(|| folder.to_path_buf())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{json, Value};

    /// The sandbox `web`, which runs, as v0.3.0 has it.
    fn source(root: &Path) -> PathBuf {
        let dir = root.join("web");
        std::fs::create_dir_all(&dir).unwrap();
        let config = json!({
            "name": "web", "image": "a", "vsock_socket": dir.join("exec.sock"),
            "mounts": [{ "host_path": root.join("web-2/data") }],
        })
        .to_string();
        let mounts = json!([
            { "tag": "agent", "host_path": dir.join("agent") },
            { "tag": "nanosb-0", "host_path": dir.join("state/.claude") },
        ]);
        let deploy = json!({ "config_json": config, "extra_mounts_json": mounts.to_string() });
        let state = json!({
            "sandbox_name": "web", "state": "running", "pid": std::process::id(), "exit_code": null,
            "started_at": chrono::Utc::now().to_rfc3339(), "config_hash": "h", "exited_at_ms": null,
            "supervisor_pid": std::process::id(),
        });
        std::fs::write(dir.join("config.json"), config).unwrap();
        std::fs::write(dir.join("deploy.json"), deploy.to_string()).unwrap();
        std::fs::write(dir.join("state.json"), state.to_string()).unwrap();
        std::fs::write(
            dir.join("origin.json"),
            r#"{"source":"cli","env_keys":[],"env_files":[],"manifest_path":null}"#,
        )
        .unwrap();
        dir
    }

    fn copy(from: &Path, to: &Path) {
        std::fs::create_dir_all(to).unwrap();
        for file in ["config.json", "deploy.json", "state.json", "origin.json"] {
            std::fs::copy(from.join(file), to.join(file)).unwrap();
        }
    }

    fn json_of(path: &Path) -> Value {
        serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
    }

    #[test]
    fn a_fork_of_v0_3_0_becomes_a_stopped_sandbox_of_its_own() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        let web = source(&root);
        let fork = root.join("web-fork");
        copy(&web, &fork);
        let before = std::fs::read(web.join("state.json")).unwrap();
        assert!(SupervisorClient::at(fork.clone()).is_running(), "the fault");

        settle(&root);
        let client = SupervisorClient::at(fork.clone());
        assert!(!client.is_running());
        let state = client.read_state().unwrap();
        assert_eq!(state.sandbox_name, "web-fork");
        assert_eq!(state.state, SandboxState::Stopped);
        assert_eq!((state.pid, state.supervisor_pid), (None, None));
        let deploy = json_of(&fork.join("deploy.json"));
        let inner =
            |key: &str| -> Value { serde_json::from_str(deploy[key].as_str().unwrap()).unwrap() };
        for config in [json_of(&fork.join("config.json")), inner("config_json")] {
            assert_eq!(config["name"], "web-fork");
            assert_eq!(config["vsock_socket"], json!(fork.join("exec.sock")));
            // Another sandbox's name that only begins like the source's.
            assert_eq!(
                config["mounts"][0]["host_path"],
                json!(root.join("web-2/data"))
            );
        }
        let mounts = inner("extra_mounts_json");
        assert_eq!(mounts[0]["host_path"], json!(fork.join("agent")));
        assert_eq!(mounts[1]["host_path"], json!(fork.join("state/.claude")));

        // The source is not touched, and a second time nothing is.
        assert_eq!(std::fs::read(web.join("state.json")).unwrap(), before);
        assert!(SupervisorClient::at(web).is_running());
        let settled = std::fs::read(fork.join("deploy.json")).unwrap();
        settle(&root);
        assert_eq!(std::fs::read(fork.join("deploy.json")).unwrap(), settled);
        assert_eq!(std::fs::read_dir(&fork).unwrap().count(), 4);
    }

    /// Its source may be gone, and the home may be spelled another way now.
    #[cfg(unix)]
    #[test]
    fn a_fork_is_its_own_also_without_its_source_and_by_another_path() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap().join("real");
        let web = source(&root);
        let fork = root.join("copy");
        copy(&web, &fork);
        std::fs::remove_dir_all(&web).unwrap();
        let link = root.with_file_name("link");
        std::os::unix::fs::symlink(&root, &link).unwrap();
        settle(&link);
        let config = json_of(&fork.join("config.json"));
        assert_eq!(config["vsock_socket"], json!(link.join("copy/exec.sock")));
        assert!(!SupervisorClient::at(fork).is_running());
    }

    /// A start of it failed since: its state is its own, its paths are not.
    #[test]
    fn a_fork_that_was_started_since_gets_its_paths() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        let web = source(&root);
        let fork = root.join("web-fork");
        copy(&web, &fork);
        let mut state = json_of(&fork.join("state.json"));
        state["sandbox_name"] = json!("web-fork");
        std::fs::write(fork.join("state.json"), state.to_string()).unwrap();
        settle(&root);
        let config = || json_of(&fork.join("config.json"));
        assert_eq!(config()["name"], "web", "it runs: nothing is changed");
        state["state"] = json!("error");
        std::fs::write(fork.join("state.json"), state.to_string()).unwrap();
        settle(&root);
        assert_eq!(config()["vsock_socket"], json!(fork.join("exec.sock")));
        assert_eq!(json_of(&fork.join("state.json")), state);
    }

    #[test]
    fn a_sandbox_that_is_itself_stays_as_it_is() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        let web = source(&root);
        // Its state alone names another: no copy that v0.3.0 made.
        let odd = root.join("odd");
        copy(&web, &odd);
        let config = std::fs::read_to_string(web.join("config.json")).unwrap();
        let config = config.replace("\"name\":\"web\"", "\"name\":\"odd\"");
        std::fs::write(odd.join("config.json"), &config).unwrap();
        settle(&root);
        assert_eq!(
            std::fs::read_to_string(odd.join("config.json")).unwrap(),
            config
        );
        assert_eq!(json_of(&odd.join("state.json"))["sandbox_name"], "web");
        assert_eq!(json_of(&web.join("state.json"))["state"], "running");
    }
}
