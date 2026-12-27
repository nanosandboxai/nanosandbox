//! The environment a stopped sandbox is started again with. Its values are in no
//! file of the sandbox: for one that was created here they are looked up as at
//! its create (stores, provider keys, env file), for any other where its records
//! say. The names stay those it had, a change of its picks waits for its recreate;
//! a name without a value refuses the start.

use std::collections::HashMap;
use std::path::Path;

use nanosb_host::boot_env::{find, origin, Found};

use crate::error::{ApiError, ApiErrorCode};
use crate::new_agent::{agent_env, EnvLayers, NewAgentReq};
use crate::settings_store::CustomKey;

type Host<'a> = &'a dyn Fn(&str) -> Option<String>;

/// For the sandbox `name` in `dir`, created here with `req` (its env file and its
/// picks, in `layers`, as they are now).
pub fn of_request(
    name: &str,
    dir: &Path,
    req: &NewAgentReq,
    host: Host<'_>,
    custom: &[CustomKey],
    layers: &EnvLayers,
) -> Result<HashMap<String, String>, ApiError> {
    let mut env = agent_env(req, host, custom, layers)?;
    let had = origin(dir);
    if had.names_env {
        env.retain(|k, _| had.env_keys.contains(k));
    }
    whole(name, find(dir, Some(&env), &|_| None))
}

/// For the sandbox `name` in `dir`, which was made elsewhere.
pub fn of_records(
    name: &str,
    dir: &Path,
    host: Host<'_>,
) -> Result<HashMap<String, String>, ApiError> {
    whole(name, find(dir, None, host))
}

fn whole(name: &str, found: Found) -> Result<HashMap<String, String>, ApiError> {
    match found.lacks() {
        None => Ok(found.env),
        Some(lacks) => Err(ApiError::new(
            ApiErrorCode::Conflict,
            format!(
                "{name} was not started: its environment can't be found ({lacks}). Set it where it was, recreate the sandbox, or run `nanosb restart -e NAME=VALUE {name}` in a terminal."
            ),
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
        };
        let env = of_request("box", &dir, &req, &key, &[], &layers).unwrap();
        let want = [
            ("ANTHROPIC_API_KEY", "key"),
            ("TOKEN", "new value"),
            ("TMPDIR", "/its/own"),
        ];
        assert_eq!(env, vars(&want).into_iter().collect());

        // A key that is gone, and a pick that was removed.
        let e = of_request("box", &dir, &req, &|_| None, &[], &EnvLayers::default()).unwrap_err();
        assert!(
            e.message.contains("no value for ANTHROPIC_API_KEY, TOKEN"),
            "{}",
            e.message
        );

        // Made by the TUI: the host's variable of that name may be another one.
        let e = of_records("box", &dir, &key).unwrap_err();
        assert!(
            e.message.contains("ANTHROPIC_API_KEY is set here, but"),
            "{}",
            e.message
        );
        assert!(!e.message.contains("key\""), "{}", e.message);
    }
}
