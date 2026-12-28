//! A fork (or a restored snapshot) is a copy of a sandbox's folder, and has to
//! become a sandbox of its own: with its name, its paths, and no run yet.
//!
//! v0.3.0 only copied. Such a folder says that it is its source, and that it runs
//! while that does; started so, it takes the source's exec socket and works in the
//! source's state folders. [`settle`] finds them and makes them their own.

use std::path::{Path, PathBuf};

use crate::starting::StartClaim;
use crate::supervisor::client::{is_served, SupervisorClient};
use crate::supervisor::{SandboxState, SupervisorState};

/// Let the saved configs in the folder `new_dir`, a copy of the sandbox `old_name`
/// with its folder at `old_dirs` (one folder, by each path it may be written with),
/// name `new_name` and its own folder (exec socket, state mounts).
pub fn rebind(
    new_dir: &Path,
    old_dirs: &[PathBuf],
    old_name: &str,
    new_name: &str,
) -> std::io::Result<()> {
    let esc = |p: &Path| {
        let s = serde_json::to_string(&p.to_string_lossy()).unwrap_or_default();
        // (Without its own quotes; a name can end with one.)
        s[1..s.len() - 1].to_string()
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
    let to = esc(new_dir);
    for file in ["deploy.json", "config.json"] {
        let path = new_dir.join(file);
        let text = match std::fs::read_to_string(&path) {
            Ok(text) => text,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => return Err(e),
        };
        // Paths inside the JSON (and inside the JSON strings it embeds).
        let mut text = text;
        for (i, old_dir) in old_dirs.iter().enumerate() {
            if old_dirs[..i].contains(old_dir) {
                continue;
            }
            let from = esc(old_dir);
            text = moved(&text, &from, &to);
            let (from2, to2) = (esc(Path::new(&from)), esc(Path::new(&to)));
            // (The same text where nothing is escaped: once is enough, or a new
            // name that begins with the old one would be named twice.)
            if from2 != from {
                text = moved(&text, &from2, &to2);
            }
        }
        let text = match file {
            "config.json" => renamed(&text, old_name, new_name)?,
            _ => {
                let mut deploy: serde_json::Value = serde_json::from_str(&text)?;
                if let Some(config) = deploy["config_json"].as_str() {
                    deploy["config_json"] = renamed(config, old_name, new_name)?.into();
                }
                deploy.to_string()
            }
        };
        write_whole(&path, text.as_bytes())?;
    }
    Ok(())
}

/// The sandbox's config `text` with its own name changed from `old` to `new`: no other
/// `name` in it, as of a volume or a label.
fn renamed(text: &str, old: &str, new: &str) -> std::io::Result<String> {
    let mut config: serde_json::Value = serde_json::from_str(text)?;
    if config["name"] == old {
        config["name"] = new.into();
    }
    Ok(config.to_string())
}

/// Write `path` as a whole or not at all, for the same readers as before.
pub(crate) fn write_whole(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let tmp = path.with_extension(format!("{}.tmp", std::process::id()));
    let write = || {
        std::fs::File::create(&tmp)?;
        if let Ok(old) = std::fs::metadata(path) {
            std::fs::set_permissions(&tmp, old.permissions())?;
        }
        std::fs::write(&tmp, bytes)?;
        nanosb_platform::fs::replace_file(&tmp, path)
    };
    write().inspect_err(|_| {
        let _ = std::fs::remove_file(&tmp);
    })
}

/// Make every folder in `root` that v0.3.0 forked a sandbox of its own, one that is
/// stopped. Every program that lists sandboxes does it first, and a start does it for
/// its own ([`settle_one`]). A folder where that fails is left as it is, with a line
/// on stderr.
pub fn settle(root: &Path) {
    for dir in std::fs::read_dir(root).into_iter().flatten().flatten() {
        // (One that is being started is left to its start.)
        match settle_one(&dir.path()) {
            Err(why) if !crate::starting::under_way(&dir.path()) => eprintln!("warning: {why}"),
            _ => {}
        }
    }
}

/// [`settle`] for the sandbox in `dir`, before it is started. `Err`: it is a copy
/// still, and would take its source's exec channel and state.
pub fn settle_one(dir: &Path) -> Result<(), String> {
    let Some((source, false)) = copy_of(dir) else {
        return Ok(());
    };
    let claim = crate::starting::claim_copy(dir).map_err(|e| not_settled(dir, &source, &e))?;
    settle_claimed(&claim).map(drop)
}

/// [`settle_one`], also for who has claimed the start.
pub fn settle_for(dir: &Path, claim: Option<&StartClaim>) -> Result<(), String> {
    match claim {
        Some(claim) => settle_claimed(claim).map(drop),
        None => settle_one(dir),
    }
}

/// [`settle_one`] for who has claimed the start; whether there was something to do.
pub fn settle_claimed(claim: &StartClaim) -> Result<bool, String> {
    // Looked at under the claim: somebody else may have done it, or started it.
    let dir = claim.dir();
    let Some((source, runs)) = copy_of(dir) else {
        return Ok(false);
    };
    if runs {
        return Err(not_settled(dir, &source, &"it runs"));
    }
    make_own(dir, &source).map_err(|e| not_settled(dir, &source, &e))?;
    // Who is told that it was done looks again: that has to end.
    match copy_of(dir) {
        Some(_) => Err(not_settled(
            dir,
            &source,
            &"its config names the other still",
        )),
        None => Ok(true),
    }
}

fn not_settled(dir: &Path, source: &str, why: &dyn std::fmt::Display) -> String {
    format!(
        "{} is a copy of the sandbox '{source}' and could not be made one of its own: {why}",
        dir.display()
    )
}

/// The sandbox whose exec channel the one in `dir` has, a fork that v0.3.0 started
/// and that runs.
pub fn runs_as(dir: &Path) -> Option<String> {
    copy_of(dir).and_then(|(source, runs)| runs.then_some(source))
}

/// The sandbox that the folder `dir` is still a copy of, and whether the copy runs:
/// its config names the other, and so does its state, or the path of its exec socket
/// when the copy was started since, or it is known to be a fork.
fn copy_of(dir: &Path) -> Option<(String, bool)> {
    let root = dir.parent()?;
    let name = dir.file_name()?.to_str()?;
    let config = std::fs::read(dir.join("config.json")).ok()?;
    let config: serde_json::Value = serde_json::from_slice(&config).ok()?;
    let source = config["name"].as_str().filter(|source| *source != name)?;
    let client = SupervisorClient::at(dir.to_path_buf());
    let state = client.read_state();
    let copied = state.is_some_and(|s| s.sandbox_name == source);
    // (One without an exec channel whose making was cut short: `make_own` notes the
    // source first.)
    let begun = || crate::boot_env::origin(dir).forked_from.is_some();
    if !copied && saved_folder(dir, source).is_none() && !begun() {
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
    Some((source.to_string(), runs))
}

/// The caller has the claim on it.
fn make_own(dir: &Path, source: &str) -> std::io::Result<()> {
    let root = dir.parent().unwrap_or(dir);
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
    let folders: Vec<PathBuf> = folders.into_iter().flatten().collect();
    rebind(dir, &folders, source, &name)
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
        // (The lock of its start is the fifth.)
        assert_eq!(std::fs::read_dir(&fork).unwrap().count(), 5);
    }

    /// A mount that is added later writes the config with blanks and lines.
    #[test]
    fn a_fork_of_a_sandbox_that_was_given_a_mount_is_its_own() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        let web = source(&root);
        let config = web.join("config.json");
        let pretty = serde_json::to_string_pretty(&json_of(&config)).unwrap();
        std::fs::write(&config, pretty).unwrap();
        let fork = root.join("web-fork");
        copy(&web, &fork);
        settle(&root);
        assert_eq!(json_of(&fork.join("config.json"))["name"], "web-fork");
        assert!(copy_of(&fork).is_none());
        // What can't be made its own is refused.
        let odd = root.join("odd");
        copy(&web, &odd);
        std::fs::write(odd.join("deploy.json"), "{").unwrap();
        let why = settle_one(&odd).unwrap_err();
        assert!(why.contains("could not be made one of its own"), "{why}");
    }

    /// Only the sandbox's own name is changed, whatever is in it.
    #[test]
    fn a_fork_changes_its_own_name_and_no_other() {
        // (Windows has no file with a quote in its name.)
        let odd = match cfg!(windows) {
            true => ("a b", "it's 2"),
            false => (r#"a"b""#, r#"it's "2""#),
        };
        for (old, new) in [("web", "web-fork"), odd] {
            let tmp = tempfile::tempdir().unwrap();
            let root = tmp.path().canonicalize().unwrap();
            let (from, to) = (root.join(old), root.join(new));
            let config = json!({
                "name": old, "vsock_socket": from.join("exec.sock"),
                "mounts": [{ "name": old, "host_path": from.join("state") }],
                "labels": { "name": old },
            });
            for (text, dir) in [
                (config.to_string(), &to),
                (serde_json::to_string_pretty(&config).unwrap(), &to),
            ] {
                std::fs::create_dir_all(dir).unwrap();
                let deploy = json!({ "config_json": text, "extra_mounts_json": "[]" });
                std::fs::write(dir.join("config.json"), &text).unwrap();
                std::fs::write(dir.join("deploy.json"), deploy.to_string()).unwrap();
                rebind(dir, std::slice::from_ref(&from), old, new).unwrap();
                let deploy = json_of(&dir.join("deploy.json"));
                let inner = serde_json::from_str(deploy["config_json"].as_str().unwrap()).unwrap();
                for config in [json_of(&dir.join("config.json")), inner] {
                    assert_eq!(config["name"], new);
                    assert_eq!(config["vsock_socket"], json!(to.join("exec.sock")));
                    assert_eq!(config["mounts"][0]["host_path"], json!(to.join("state")));
                    assert_eq!(config["mounts"][0]["name"], old, "a volume's");
                    assert_eq!(config["labels"]["name"], old, "a label");
                }
            }
        }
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
        let deploy = std::fs::read_to_string(fork.join("deploy.json")).unwrap();
        assert!(!deploy.contains("/web/"), "{deploy}");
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
        assert_eq!(runs_as(&fork).as_deref(), Some("web"));
        assert_eq!(runs_as(&web), None);
        state["state"] = json!("error");
        std::fs::write(fork.join("state.json"), state.to_string()).unwrap();
        settle(&root);
        assert_eq!(config()["vsock_socket"], json!(fork.join("exec.sock")));
        assert_eq!(json_of(&fork.join("state.json")), state);
    }

    /// Whatever was written when it was cut short, the next one does the rest.
    #[test]
    fn a_fork_whose_settling_was_cut_short_is_settled_by_the_next() {
        for channel in [true, false] {
            for done in 0..=3 {
                let tmp = tempfile::tempdir().unwrap();
                let root = tmp.path().canonicalize().unwrap();
                let (web, fork) = (source(&root), root.join("web-fork"));
                if !channel {
                    let mut config = json_of(&web.join("config.json"));
                    config["vsock_socket"] = Value::Null;
                    let mut deploy = json_of(&web.join("deploy.json"));
                    deploy["config_json"] = json!(config.to_string());
                    std::fs::write(web.join("config.json"), config.to_string()).unwrap();
                    std::fs::write(web.join("deploy.json"), deploy.to_string()).unwrap();
                }
                copy(&web, &fork);
                settle(&root);
                // In the order in which they are written.
                let files = ["origin.json", "state.json", "deploy.json", "config.json"];
                let whole = files.map(|file| json_of(&fork.join(file)));
                for file in &files[done..] {
                    std::fs::copy(web.join(file), fork.join(file)).unwrap();
                }
                settle(&root);
                let now = files.map(|file| json_of(&fork.join(file)));
                assert_eq!(now, whole, "channel {channel}, {done} files were written");
            }
        }
    }

    /// Whoever starts it settles it; a second one waits, and none does half of it.
    #[test]
    fn a_fork_is_settled_under_the_claim_of_its_start() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        let fork = root.join("web-fork");
        copy(&source(&root), &fork);
        let claim = crate::starting::claim_copy(&fork).unwrap();
        settle(&root);
        let why = settle_one(&fork).unwrap_err();
        assert!(why.contains("copy of the sandbox 'web'"), "{why}");
        assert_eq!(json_of(&fork.join("config.json"))["name"], "web");
        assert_eq!(settle_claimed(&claim), Ok(true));
        assert_eq!(settle_claimed(&claim), Ok(false));
        assert_eq!(json_of(&fork.join("config.json"))["name"], "web-fork");
        assert_eq!(json_of(&fork.join("origin.json"))["forked_from"], "web");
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
