//! Drawer Env tab: a sandbox's runtime secret store.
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

/// An environment-variable style key: `[A-Za-z_][A-Za-z0-9_]*`.
pub fn valid_key(key: &str) -> bool {
    let mut chars = key.chars();
    chars
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

fn check_key(key: &str) -> Result<(), ApiError> {
    if valid_key(key) {
        Ok(())
    } else {
        Err(ApiError::new(
            ApiErrorCode::Conflict,
            format!("'{key}' is not a valid secret name (letters, digits and _)"),
        ))
    }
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
    use nanosb_client::protocol::{Response, SecretEntry};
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
        let empty = set(&client, &caps(), "box", "TOKEN", "").unwrap_err();
        assert_eq!(empty.code, ApiErrorCode::Conflict);
        set(&client, &caps(), "box", "TOKEN", "v4lue").unwrap();
        let reqs = h.requests();
        assert_eq!(reqs.len(), 1, "invalid input never reaches the runtime");
        assert!(reqs[0].contains(r#""key":"TOKEN""#), "{reqs:?}");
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
