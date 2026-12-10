//! Drawer Env tab and the Secrets page: the runtime secret stores.
//!
//! Secret values travel one way only — from the UI into the runtime
//! (`secret_set`). Nothing returned to the WebView carries a value:
//! [`SecretName`] has no value field, whatever the runtime answers.

use nanosb_client::SandboxClient;
use serde::Serialize;
use tauri::AppHandle;
use ts_rs::TS;

use super::sandboxes::{blocking, connect, require_cap};
use crate::error::{ApiError, ApiErrorCode};

/// A secret's name. Deliberately has no value field.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct SecretName {
    pub key: String,
}

/// One secret on the Secrets page: which running sandbox holds it, and its
/// name. Deliberately has no value field.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct SecretRow {
    pub sandbox: String,
    pub key: String,
}

/// A running sandbox whose secret names could not be listed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct SecretsFailure {
    pub sandbox: String,
    pub error: ApiError,
}

/// The Secrets page: secret names across every running sandbox (a store
/// lives in a running sandbox's memory, so stopped ones have none), plus
/// the sandboxes that could not answer.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct SecretsOverview {
    /// Running sandboxes, sorted (the page's sandbox picker).
    pub sandboxes: Vec<String>,
    /// Sorted by sandbox, then key.
    pub rows: Vec<SecretRow>,
    pub failed: Vec<SecretsFailure>,
}

/// An environment-variable style key: `[A-Za-z_][A-Za-z0-9_]*`.
pub fn valid_key(key: &str) -> bool {
    let mut chars = key.chars();
    chars
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// The Secret name field's rule (`validation::secret_name`), plus non-empty.
fn check_key(key: &str) -> Result<(), ApiError> {
    if key.is_empty() {
        return Err(ApiError::new(
            ApiErrorCode::Conflict,
            "Secret name: Type a name",
        ));
    }
    crate::validation::field_error("Secret name", crate::validation::secret_name(key))
}

/// The names of `sandbox`'s secrets, sorted. Values are dropped here even if
/// a runtime sends them.
pub fn list(
    client: &SandboxClient,
    capabilities: &[String],
    sandbox: &str,
) -> Result<Vec<SecretName>, ApiError> {
    require_cap(capabilities, "secrets")?;
    let mut out: Vec<SecretName> = client
        .sandbox(sandbox.to_string())
        .secret_list()?
        .into_iter()
        .map(|e| SecretName { key: e.key })
        .collect();
    out.sort();
    Ok(out)
}

/// Every running sandbox's secret names. A sandbox that fails to answer is
/// reported in `failed` (the others are still listed); values are dropped.
pub fn overview(
    client: &SandboxClient,
    capabilities: &[String],
) -> Result<SecretsOverview, ApiError> {
    use nanosb_protocol::SandboxState;
    require_cap(capabilities, "secrets")?;
    let mut sandboxes: Vec<String> = client
        .list(false)?
        .into_iter()
        .filter(|i| i.state == SandboxState::Running)
        .map(|i| i.name)
        .collect();
    sandboxes.sort();
    let mut out = SecretsOverview {
        sandboxes: sandboxes.clone(),
        ..SecretsOverview::default()
    };
    for sandbox in sandboxes {
        match list(client, capabilities, &sandbox) {
            Ok(names) => out.rows.extend(names.into_iter().map(|n| SecretRow {
                sandbox: sandbox.clone(),
                key: n.key,
            })),
            Err(error) => out.failed.push(SecretsFailure { sandbox, error }),
        }
    }
    Ok(out)
}

/// Set (or replace) `key` in `sandbox`'s secret store.
pub fn set(
    client: &SandboxClient,
    capabilities: &[String],
    sandbox: &str,
    key: &str,
    value: &str,
) -> Result<(), ApiError> {
    require_cap(capabilities, "secrets")?;
    check_key(key)?;
    if value.is_empty() {
        return Err(ApiError::new(
            ApiErrorCode::Conflict,
            "a secret needs a value",
        ));
    }
    crate::validation::field_error("Secret value", crate::validation::secret_value(value))?;
    client.sandbox(sandbox.to_string()).secret_set(key, value)?;
    Ok(())
}

/// Remove `key` from `sandbox`'s secret store.
pub fn remove(
    client: &SandboxClient,
    capabilities: &[String],
    sandbox: &str,
    key: &str,
) -> Result<(), ApiError> {
    require_cap(capabilities, "secrets")?;
    check_key(key)?;
    client.sandbox(sandbox.to_string()).secret_remove(key)?;
    Ok(())
}

/// The Secrets page's list (names only, see [`overview`]).
#[tauri::command]
pub async fn secrets_overview(app: AppHandle) -> Result<SecretsOverview, ApiError> {
    blocking(move || {
        let (client, status) = connect(&app)?;
        overview(&client, &status.capabilities)
    })
    .await
}

#[tauri::command]
pub async fn secret_list(app: AppHandle, sandbox: String) -> Result<Vec<SecretName>, ApiError> {
    blocking(move || {
        let (client, status) = connect(&app)?;
        list(&client, &status.capabilities, &sandbox)
    })
    .await
}

/// Store `value` under `key` (the value is never sent back to the WebView).
#[tauri::command]
pub async fn secret_set(
    app: AppHandle,
    sandbox: String,
    key: String,
    value: String,
) -> Result<(), ApiError> {
    blocking(move || {
        let (client, status) = connect(&app)?;
        set(&client, &status.capabilities, &sandbox, &key, &value)
    })
    .await
}

#[tauri::command]
pub async fn secret_remove(app: AppHandle, sandbox: String, key: String) -> Result<(), ApiError> {
    blocking(move || {
        let (client, status) = connect(&app)?;
        remove(&client, &status.capabilities, &sandbox, &key)
    })
    .await
}

#[cfg(test)]
mod tests {
    use nanosb_client::protocol::{Response, SandboxInfo, SandboxList, SecretEntry};
    use nanosb_client::testserver::FakeHelper;

    use super::*;

    fn caps() -> Vec<String> {
        vec!["lifecycle".into(), "secrets".into()]
    }

    fn secrets(keys: &[(&str, Option<&str>)]) -> Response {
        Response::Secrets {
            secrets: keys
                .iter()
                .map(|(k, v)| SecretEntry {
                    key: k.to_string(),
                    value: v.map(str::to_string),
                })
                .collect(),
        }
    }

    #[test]
    fn secret_list_never_contains_values() {
        let h = FakeHelper::start();
        // A runtime that (wrongly) echoes a value back.
        h.push_response(&secrets(&[
            ("OPENAI_API_KEY", Some("sk-s3cret")),
            ("ANTHROPIC_API_KEY", None),
        ]));
        let client = SandboxClient::connect(h.path()).unwrap();
        let got = list(&client, &caps(), "box").unwrap();
        assert_eq!(
            got.iter().map(|s| s.key.as_str()).collect::<Vec<_>>(),
            vec!["ANTHROPIC_API_KEY", "OPENAI_API_KEY"]
        );
        let json = serde_json::to_string(&got).unwrap();
        assert!(!json.contains("s3cret"), "{json}");
        assert!(!json.contains("value"), "{json}");
        // The DTO type itself has no value field for the WebView to read.
        let decl = SecretName::decl(&ts_rs::Config::default());
        assert!(!decl.contains("value"), "{decl}");
    }

    #[test]
    fn secret_set_validates_and_sends_the_value_only_inbound() {
        let h = FakeHelper::start();
        h.push_script(r#"{"type":"ok","version":"1"}"#);
        let client = SandboxClient::connect(h.path()).unwrap();
        let bad = set(&client, &caps(), "box", "1BAD", "v").unwrap_err();
        assert_eq!(bad.code, ApiErrorCode::Conflict);
        // The Secret name / value fields' messages (validation.rs).
        assert_eq!(bad.message, "Secret name: Start with a letter or _");
        let nul = set(&client, &caps(), "box", "TOKEN", "a\0b").unwrap_err();
        assert_eq!(
            nul.message,
            "Secret value: The value contains a NUL character"
        );
        let empty = set(&client, &caps(), "box", "TOKEN", "").unwrap_err();
        assert_eq!(empty.code, ApiErrorCode::Conflict);
        set(&client, &caps(), "box", "TOKEN", "v4lue").unwrap();
        let reqs = h.requests();
        assert_eq!(reqs.len(), 1, "invalid input never reaches the runtime");
        assert!(reqs[0].contains(r#""key":"TOKEN""#), "{reqs:?}");
    }

    fn info(name: &str, state: nanosb_client::protocol::SandboxState) -> SandboxInfo {
        SandboxInfo {
            name: name.into(),
            state,
            image: "img".into(),
            pid: None,
            exit_code: None,
            started_at: None,
            config_hash: None,
            detached: false,
            ephemeral: false,
            labels: Default::default(),
        }
    }

    fn running(names: &[&str]) -> Response {
        use nanosb_client::protocol::SandboxState;
        Response::List(SandboxList {
            sandboxes: names
                .iter()
                .map(|n| info(n, SandboxState::Running))
                .chain([info("stopped-one", SandboxState::Stopped)])
                .collect(),
            next_cursor: None,
        })
    }

    #[test]
    fn secrets_overview_never_contains_values() {
        let h = FakeHelper::start();
        h.push_response(&running(&["zeta", "alpha"]));
        h.push_response(&secrets(&[("OPENAI_API_KEY", Some("sk-s3cret"))]));
        h.push_response(&secrets(&[
            ("GITHUB_TOKEN", Some("ghp_t0ken")),
            ("A", None),
        ]));
        let client = SandboxClient::connect(h.path()).unwrap();
        let got = overview(&client, &caps()).unwrap();
        assert_eq!(got.sandboxes, vec!["alpha", "zeta"], "running only, sorted");
        let rows: Vec<(&str, &str)> = got
            .rows
            .iter()
            .map(|r| (r.sandbox.as_str(), r.key.as_str()))
            .collect();
        assert_eq!(
            rows,
            vec![
                ("alpha", "OPENAI_API_KEY"),
                ("zeta", "A"),
                ("zeta", "GITHUB_TOKEN")
            ]
        );
        assert!(got.failed.is_empty());
        let json = serde_json::to_string(&got).unwrap();
        for leaked in ["s3cret", "t0ken", "value"] {
            assert!(!json.contains(leaked), "{json}");
        }
        let decl = SecretRow::decl(&ts_rs::Config::default());
        assert!(!decl.contains("value"), "{decl}");
    }

    #[test]
    fn secrets_overview_reports_per_sandbox_errors() {
        let h = FakeHelper::start();
        h.push_response(&running(&["a", "b", "c"]));
        h.push_response(&secrets(&[("K1", None)]));
        h.push_script(r#"{"type":"error","code":"not_found","message":"sandbox 'b' is gone"}"#);
        h.push_response(&secrets(&[("K3", None)]));
        let client = SandboxClient::connect(h.path()).unwrap();
        let got = overview(&client, &caps()).unwrap();
        assert_eq!(
            got.rows.iter().map(|r| r.key.as_str()).collect::<Vec<_>>(),
            vec!["K1", "K3"],
            "one failure does not hide the others"
        );
        assert_eq!(got.failed.len(), 1);
        assert_eq!(got.failed[0].sandbox, "b");
        assert!(
            got.failed[0].error.message.contains("gone"),
            "{:?}",
            got.failed
        );
        // Without the capability nothing is asked.
        let none = overview(&client, &["lifecycle".to_string()]).unwrap_err();
        assert_eq!(none.code, ApiErrorCode::Unsupported);
    }

    #[test]
    fn valid_keys_look_like_env_vars() {
        for k in ["A", "_X", "OPENAI_API_KEY", "k9"] {
            assert!(valid_key(k), "{k}");
        }
        for k in ["", "9A", "A-B", "A B", "Ä"] {
            assert!(!valid_key(k), "{k}");
        }
    }
}
