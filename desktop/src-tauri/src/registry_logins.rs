//! The logins for private image registries as the Images page has them
//! (*Registries*): `nanosb_registry_logins`, which keeps them encrypted, for
//! every pull. A password goes in and never comes back to the page.

use std::path::Path;

use nanosb_registry_logins::{self as logins, Error, Logins};
use serde::Serialize;
use ts_rs::TS;

use crate::error::{ApiError, ApiErrorCode};

/// A login as the page lists it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct RegistryLogin {
    /// `ghcr.io`, `registry.example.com:5000`; Docker Hub is `docker.io`.
    pub registry: String,
    pub username: String,
}

pub fn failed(e: Error) -> ApiError {
    let code = match e {
        Error::Invalid(_) => ApiErrorCode::InvalidInput,
        Error::Unreadable(_) => ApiErrorCode::Conflict,
        Error::Io { .. } => return ApiError::internal(e.to_string()),
    };
    ApiError::new(code, e.to_string())
}

fn shown(all: Result<Logins, Error>) -> Result<Vec<RegistryLogin>, ApiError> {
    let all = all.map_err(failed)?;
    let login = |(registry, username): (&str, &str)| RegistryLogin {
        registry: registry.to_string(),
        username: username.to_string(),
    };
    Ok(all.names().map(login).collect())
}

/// The logins, by registry, without their passwords.
pub fn list(home: &Path) -> Result<Vec<RegistryLogin>, ApiError> {
    shown(logins::load(home))
}

/// Add the login for `registry`, or change it; without a `password` the one
/// it has stays.
pub fn save(
    home: &Path,
    registry: &str,
    username: &str,
    password: Option<&str>,
) -> Result<Vec<RegistryLogin>, ApiError> {
    shown(logins::save(home, registry, username, password))
}

/// Delete the login for `registry`.
pub fn remove(home: &Path, registry: &str) -> Result<Vec<RegistryLogin>, ApiError> {
    shown(logins::remove(home, registry))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_page_gets_no_password() {
        let home = tempfile::tempdir().unwrap();
        let home = home.path();
        let all = save(home, "ghcr.io", "dana", Some("hush")).unwrap();
        let json = serde_json::to_string(&all).unwrap();
        assert_eq!(json, r#"[{"registry":"ghcr.io","username":"dana"}]"#);
        assert_eq!(list(home).unwrap(), all);
        let e = save(home, "ghcr", "dana", Some("hush")).unwrap_err();
        assert_eq!(e.code, ApiErrorCode::InvalidInput);
        std::fs::write(home.join(logins::FOLDER).join("logins.vault"), "x").unwrap();
        assert_eq!(list(home).unwrap_err().code, ApiErrorCode::Conflict);
        assert_eq!(
            remove(home, "ghcr.io").unwrap_err().code,
            ApiErrorCode::Conflict
        );
    }
}
