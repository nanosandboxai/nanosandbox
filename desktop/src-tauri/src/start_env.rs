//! The environment a stopped sandbox is started again with. Its values are in no
//! file of the sandbox: for one that was created here they are looked up as at
//! its create (stores, provider keys, env file), and so is one the app imported from
//! a sandbox.yml; for any other where its records say. The names stay those it had, a change of its picks waits for its recreate;
//! a name without a value refuses the start. `None`: an earlier version did not
//! record whether it had one; it starts, and its notice says so.

use std::collections::HashMap;
use std::path::Path;

use nanosb_host::boot_env::{find, origin, Found, Host};

use crate::error::{ApiError, ApiErrorCode};
use crate::new_agent::{agent_env, EnvLayers, NewAgentReq};
use crate::settings_store::CustomKey;

/// A variable the app finds: its own environment, the login shell, its stores.
type Lookup<'a> = &'a dyn Fn(&str) -> Option<String>;

/// For the sandbox `name` in `dir`, created here with `req` (its env file and its
/// picks, in `layers`, as they are now).
pub fn of_request(
    name: &str,
    dir: &Path,
    req: &NewAgentReq,
    host: Lookup<'_>,
    custom: &[CustomKey],
    layers: &EnvLayers,
) -> Result<Option<HashMap<String, String>>, ApiError> {
    let mut env = agent_env(req, host, custom, layers)?;
    // With what the agent's plan sets, which an earlier version did not record.
    if let Ok(agent) = req.agent.trim().parse::<sandbox::AgentType>() {
        let permissions = req.permissions.as_deref().and_then(|p| p.parse().ok());
        env = sandbox::deploy::AgentCommandBuilder::build_env(
            &agent,
            req.headless_prompt.is_some(),
            permissions.unwrap_or_default(),
            &env,
        );
    }
    let had = origin(dir);
    env.retain(|k, _| !had.own_env.contains_key(k));
    if had.names_env {
        env.retain(|k, _| had.env_keys.contains(k));
    }
    whole(
        name,
        find(dir, Some(&env), Host::of_other(&|_| None)),
        |_| match had.forked_from {
            // (A fork can't be recreated.)
            Some(_) => "Set it again where it was, then start it.".to_string(),
            None => "Set it again where it was, or recreate the sandbox.".to_string(),
        },
    )
}

/// Whether the app imported the sandbox in `dir` (its labels in `config.json`; only
/// the app gives a sandbox of a sandbox.yml such labels).
fn imported(dir: &Path) -> bool {
    use crate::dto::label_keys::{AGENT, IMPORTED, PROJECT};
    let config = std::fs::read(dir.join("config.json")).unwrap_or_default();
    let config: serde_json::Value = serde_json::from_slice(&config).unwrap_or_default();
    origin(dir).source == "manifest"
        && [IMPORTED, AGENT, PROJECT]
            .iter()
            .any(|label| config["labels"][label].is_string())
}

/// For the sandbox `name` in `dir`, which the app did not create. One that it imported
/// gets what its sandbox.yml says with the values of now, looked up as at its import:
/// in the app's `process`, then in the file's `env_file`; in the whole `host` (login
/// shell, stores) only what neither has, and then `say` tells which.
pub fn of_records(
    name: &str,
    dir: &Path,
    say: &dyn Fn(String),
    process: Lookup<'_>,
    host: Lookup<'_>,
) -> Result<Option<HashMap<String, String>>, ApiError> {
    if imported(dir) {
        let origin = origin(dir);
        let found = find(dir, None, Host::of_maker(process, host));
        if !found.moved.is_empty() && found.lacks().is_none() {
            let names: Vec<&str> = found.moved.iter().map(String::as_str).collect();
            say(format!(
                "{name}: the value of {} comes from your login shell or Settings and may differ from its last run.",
                names.join(", ")
            ));
        }
        return whole(name, found, |found| {
            let lost = found.missing.iter().chain(&found.unsure);
            match lost.into_iter().any(|k| origin.given_keys.contains(k)) {
                    // Its sandbox.yml doesn't have that one.
                    true => format!(
                        "It was given in a terminal, and is given again there: `{}`.",
                        found.restart_command(name, &origin)
                    ),
                    false => "Set it under Settings, Provider keys, or in the env file of its sandbox.yml, then start it again.".to_string(),
                }
        });
    }
    whole(name, find(dir, None, Host::of_other(host)), |found| {
        format!(
            "To start it with the values of now, run `{}` in a terminal.",
            found.restart_command(name, &origin(dir))
        )
    })
}

/// All of it, or an error that ends with what the user can do.
fn whole(
    name: &str,
    found: Found,
    way: impl FnOnce(&Found) -> String,
) -> Result<Option<HashMap<String, String>>, ApiError> {
    match found.lacks() {
        None => Ok((!found.unnamed).then_some(found.env)),
        Some(lacks) => Err(ApiError::new(
            ApiErrorCode::Conflict,
            format!("{name} was not started: {lacks}. {}", way(&found)),
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nanosb_host::deploy::Origin;

    fn vars(vars: &[(&str, &str)]) -> Vec<(String, String)> {
        vars.iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect()
    }

    /// A Start has what the sandbox had, with the values of now, and nothing that
    /// waits for its recreate.
    #[test]
    fn a_start_looks_up_what_the_sandbox_had() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("box");
        std::fs::create_dir(&dir).unwrap();
        let mut had = Origin::given(r#"{"ANTHROPIC_API_KEY":"","TOKEN":"","TMPDIR":"/its/own"}"#);
        had.own_env.insert("TMPDIR".into(), "/its/own".into());
        std::fs::write(dir.join("origin.json"), had.to_json()).unwrap();
        let req = NewAgentReq {
            agent: "claude".into(),
            ..NewAgentReq::default()
        };
        let key = |k: &str| (k == "ANTHROPIC_API_KEY").then(|| "key".to_string());
        let layers = EnvLayers {
            app: vars(&[("ADDED_LATER", "x")]),
            sandbox: vars(&[("TOKEN", "new value")]),
            own: Vec::new(),
        };
        let env = of_request("box", &dir, &req, &key, &[], &layers).unwrap();
        let want = [
            ("ANTHROPIC_API_KEY", "key"),
            ("TOKEN", "new value"),
            ("TMPDIR", "/its/own"),
        ];
        assert_eq!(env, Some(vars(&want).into_iter().collect()));

        // A key that is gone, and a pick that was removed.
        let e = of_request("box", &dir, &req, &|_| None, &[], &EnvLayers::default()).unwrap_err();
        assert!(
            e.message.contains("no value for ANTHROPIC_API_KEY, TOKEN"),
            "{}",
            e.message
        );

        // Made by the TUI: the host's variable of that name may be another one.
        let e = of_records("box", &dir, &|_| {}, &|_| None, &key).unwrap_err();
        assert_eq!(
            e.message,
            "box was not started: no value for TOKEN; the value of ANTHROPIC_API_KEY may have \
             changed since its last run. To start it with the values of now, run `nanosb restart \
             -e ANTHROPIC_API_KEY -e TOKEN=VALUE box` in a terminal."
        );
        // What the plan sets is not of the request.
        had.own_env.clear();
        std::fs::write(dir.join("origin.json"), had.to_json()).unwrap();
        let env = of_request("box", &dir, &req, &key, &[], &layers).unwrap();
        assert_eq!(env.unwrap()["TMPDIR"], "/home/developer/.nanosandbox");

        // The app imported it: a key that was changed in Settings is the new value, as
        // for a sandbox it created. `nanosb apply` made the other.
        let yml = tmp.path().join("sandbox.yml");
        let text = "sandboxes: { box: { image: alpine, env: { KEY: '${ANTHROPIC_API_KEY}' } } }";
        std::fs::write(&yml, text).unwrap();
        let of_yml = Origin::manifest(Some(yml.display().to_string()), vec!["KEY".into()]);
        std::fs::write(dir.join("origin.json"), of_yml.to_json()).unwrap();
        let labels = |labels: &str| {
            let config = format!(r#"{{"name":"box","labels":{labels}}}"#);
            std::fs::write(dir.join("config.json"), config).unwrap();
        };
        labels(r#"{"nanosb.imported":"true"}"#);
        let env = of_records("box", &dir, &|_| {}, &|_| None, &key)
            .unwrap()
            .unwrap();
        assert_eq!(env["KEY"], "key");
        let e = of_records("box", &dir, &|_| {}, &|_| None, &|_| None)
            .unwrap_err()
            .message;
        assert!(e.contains("no value for KEY"), "{e}");
        assert!(e.contains("Settings") && !e.contains("terminal"), "{e}");
        // A name that a terminal gave is not in the file.
        let with = |keys: &[&str]| {
            let mut now = of_yml.clone();
            now.env_keys.extend(keys.iter().map(|k| k.to_string()));
            now.given_keys = keys.iter().map(|k| k.to_string()).collect();
            std::fs::write(dir.join("origin.json"), now.to_json()).unwrap();
        };
        with(&["EXTRA"]);
        let e = of_records("box", &dir, &|_| {}, &|_| None, &key)
            .unwrap_err()
            .message;
        assert!(e.contains("`nanosb restart -e EXTRA=VALUE box`"), "{e}");
        with(&[]);
        // The project's own key in the env file, and a personal one in Settings: the
        // import takes the project's, and so does each start.
        let text = "sandboxes: { box: { image: alpine, env_file: .env, env: { KEY: '${ANTHROPIC_API_KEY}' } } }";
        std::fs::write(&yml, text).unwrap();
        std::fs::write(tmp.path().join(".env"), "ANTHROPIC_API_KEY=project\n").unwrap();
        let env = of_records("box", &dir, &|_| {}, &|_| None, &key)
            .unwrap()
            .unwrap();
        assert_eq!(env["KEY"], "project");
        let process = |k: &str| (k == "ANTHROPIC_API_KEY").then(|| "process".to_string());
        let env = of_records("box", &dir, &|_| {}, &process, &key)
            .unwrap()
            .unwrap();
        assert_eq!(env["KEY"], "process");
        // The file is gone: the personal key takes its place, which is said.
        std::fs::remove_file(tmp.path().join(".env")).unwrap();
        let said = std::cell::RefCell::new(Vec::new());
        let say = |text: String| said.borrow_mut().push(text);
        let env = of_records("box", &dir, &say, &|_| None, &key)
            .unwrap()
            .unwrap();
        assert_eq!(env["KEY"], "key");
        assert_eq!(said.borrow().len(), 1);
        assert!(
            said.borrow()[0].contains("the value of KEY comes from your login shell or Settings"),
            "{said:?}"
        );
        std::fs::write(tmp.path().join(".env"), "").unwrap();
        labels(r#"{"mine":"x"}"#);
        let e = of_records("box", &dir, &|_| {}, &|_| None, &key)
            .unwrap_err()
            .message;
        assert!(e.contains("`nanosb restart box` in a terminal"), "{e}");

        // An earlier version recorded no names.
        std::fs::write(dir.join("origin.json"), r#"{"source":"cli"}"#).unwrap();
        assert_eq!(
            of_records("box", &dir, &|_| {}, &|_| None, &key).unwrap(),
            None
        );
        let env = of_request("box", &dir, &req, &key, &[], &layers).unwrap();
        let env = env.expect("the app knows it");
        assert_eq!(env["TOKEN"], "new value");
        assert_eq!(env["CLAUDE_CONFIG_DIR"], "/home/developer/.claude");
    }
}
