//! Registry Authentication
//!
//! Provides credential management for OCI registries: the logins the user gave
//! nanosandbox itself (`nanosb_registry_logins`, written by the desktop app),
//! then those of Docker's config.json.

use crate::error::{Error, Result};
use nanosb_registry_logins::Logins;
use oci_client::secrets::RegistryAuth;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use tracing::{debug, warn};

/// Docker config.json structure
#[derive(Debug, Default, serde::Deserialize)]
struct DockerConfig {
    #[serde(default)]
    auths: HashMap<String, AuthEntry>,
    #[serde(rename = "credsStore", default)]
    creds_store: Option<String>,
    #[serde(rename = "credHelpers", default)]
    cred_helpers: HashMap<String, String>,
}

/// Auth entry in Docker config
#[derive(Debug, serde::Deserialize)]
struct AuthEntry {
    auth: Option<String>,
    username: Option<String>,
    password: Option<String>,
}

/// What a credential helper answers to `get`.
#[derive(serde::Deserialize)]
#[serde(rename_all = "PascalCase")]
struct HelperAnswer {
    username: String,
    secret: String,
}

/// How long a credential helper may take: long enough to unlock a keychain by hand.
const HELPER_WAIT: std::time::Duration = std::time::Duration::from_secs(30);

/// Credential store for registry authentication
#[derive(Debug)]
pub struct CredentialStore {
    /// The logins given to nanosandbox itself: they go before Docker's.
    own: Logins,
    /// Parsed credentials by registry
    credentials: HashMap<String, (String, String)>,
    /// Default credential helper
    default_helper: Option<String>,
    /// Per-registry credential helpers
    cred_helpers: HashMap<String, String>,
    helper_wait: std::time::Duration,
    /// Where the helpers are, when not on the `PATH`.
    helpers_in: Option<PathBuf>,
    /// The helper that did not answer in time, and what the user is told.
    silent: std::sync::Mutex<Option<(String, String)>>,
}

impl CredentialStore {
    /// Create an empty credential store
    pub fn empty() -> Self {
        Self {
            own: Logins::default(),
            credentials: HashMap::new(),
            default_helper: None,
            cred_helpers: HashMap::new(),
            helper_wait: HELPER_WAIT,
            helpers_in: None,
            silent: Default::default(),
        }
    }

    /// One that asks `docker-credential-<helper>` in `dir`. (Its test has a script for one.)
    #[cfg(all(test, unix))]
    pub(crate) fn asking(dir: &std::path::Path, helper: &str) -> Self {
        let mut store = Self::empty();
        store.default_helper = Some(helper.to_string());
        store.helpers_in = Some(dir.to_path_buf());
        store
    }

    /// Load the logins of nanosandbox and those of the default Docker config locations
    pub fn load() -> Result<Self> {
        let docker = Self::load_from_paths(&Self::default_config_paths())?;
        Ok(docker.with_own(&nanosb_platform::sys::nanosb_home()))
    }

    /// With the logins under `home` before the others. Ones that can't be read
    /// leave the others.
    fn with_own(mut self, home: &Path) -> Self {
        match nanosb_registry_logins::load(home) {
            Ok(own) => self.own = own,
            Err(e) => warn!("{e}"),
        }
        self
    }

    /// Load credentials from specific paths
    pub fn load_from_paths(paths: &[PathBuf]) -> Result<Self> {
        let mut credentials = HashMap::new();
        let mut default_helper = None;
        let mut cred_helpers = HashMap::new();

        for path in paths {
            if path.exists() {
                debug!("Loading Docker config from {:?}", path);
                match Self::parse_config(path) {
                    Ok(config) => {
                        // Merge auths
                        for (registry, auth) in config.auths {
                            if let Some((user, pass)) = Self::decode_auth(&auth) {
                                credentials
                                    .insert(Self::normalize_registry(&registry), (user, pass));
                            }
                        }
                        // Use first found helper
                        if default_helper.is_none() {
                            default_helper = config.creds_store;
                        }
                        // Merge cred helpers
                        for (registry, helper) in config.cred_helpers {
                            cred_helpers.insert(Self::normalize_registry(&registry), helper);
                        }
                    }
                    Err(e) => {
                        warn!("Failed to parse Docker config {:?}: {}", path, e);
                    }
                }
            }
        }

        Ok(Self {
            own: Logins::default(),
            credentials,
            default_helper,
            cred_helpers,
            helper_wait: HELPER_WAIT,
            helpers_in: None,
            silent: Default::default(),
        })
    }

    /// Get default config file paths
    fn default_config_paths() -> Vec<PathBuf> {
        let mut paths = Vec::new();

        // XDG_RUNTIME_DIR/containers/auth.json (Linux)
        if let Some(runtime_dir) = dirs::runtime_dir() {
            paths.push(runtime_dir.join("containers").join("auth.json"));
        }

        // ~/.config/containers/auth.json
        if let Some(config_dir) = dirs::config_dir() {
            paths.push(config_dir.join("containers").join("auth.json"));
        }

        // $DOCKER_CONFIG/config.json, else ~/.docker/config.json, as Docker does
        let docker = match std::env::var_os("DOCKER_CONFIG").filter(|d| !d.is_empty()) {
            Some(dir) => Some(PathBuf::from(dir)),
            None => dirs::home_dir().map(|home| home.join(".docker")),
        };
        paths.extend(docker.map(|dir| dir.join("config.json")));

        paths
    }

    /// Parse a Docker config file
    fn parse_config(path: &PathBuf) -> Result<DockerConfig> {
        let content = std::fs::read_to_string(path)?;
        let config: DockerConfig = serde_json::from_str(&content)?;
        Ok(config)
    }

    /// Decode base64 auth string to (username, password)
    fn decode_auth(auth: &AuthEntry) -> Option<(String, String)> {
        // Try username/password fields first
        if let (Some(user), Some(pass)) = (&auth.username, &auth.password) {
            return Some((user.clone(), pass.clone()));
        }

        // Try base64-encoded auth field
        if let Some(auth_str) = &auth.auth {
            if let Ok(decoded) = base64_decode(auth_str) {
                if let Some((user, pass)) = decoded.split_once(':') {
                    return Some((user.to_string(), pass.to_string()));
                }
            }
        }

        None
    }

    /// Normalize registry name for lookup
    fn normalize_registry(registry: &str) -> String {
        let registry = registry.trim_start_matches("https://");
        let registry = registry.trim_start_matches("http://");
        let registry = registry.trim_end_matches('/');

        // Handle Docker Hub special case
        match registry {
            "index.docker.io" | "index.docker.io/v1" | "registry-1.docker.io" => {
                "docker.io".to_string()
            }
            other => other.to_string(),
        }
    }

    /// Get authentication for a registry
    pub fn get_auth(&self, registry: &str) -> RegistryAuth {
        let normalized = Self::normalize_registry(registry);

        // The user gave nanosandbox a login of its own.
        if let Some((user, pass)) = self.own.get(&normalized) {
            debug!("Using nanosandbox's own login for registry: {}", normalized);
            return RegistryAuth::Basic(user.to_string(), pass.to_string());
        }

        // Check if there's a credential helper for this registry
        if let Some(helper) = self.cred_helpers.get(&normalized) {
            if let Some(auth) = self.get_from_helper(helper, &normalized) {
                return auth;
            }
        }

        // Check if there's a default credential helper
        if let Some(helper) = &self.default_helper {
            if let Some(auth) = self.get_from_helper(helper, &normalized) {
                return auth;
            }
        }

        // Check stored credentials
        if let Some((user, pass)) = self.credentials.get(&normalized) {
            debug!("Found credentials for registry: {}", normalized);
            return RegistryAuth::Basic(user.clone(), pass.clone());
        }

        // Try matching with registry prefix (e.g., ghcr.io matches ghcr.io/user, and
        // never ghcr.io.example.com, which is somebody else's)
        for (stored_registry, (user, pass)) in &self.credentials {
            let rest = normalized.strip_prefix(stored_registry.as_str());
            if rest.is_some_and(|rest| rest.starts_with('/')) {
                debug!(
                    "Found prefix-matched credentials for registry: {}",
                    normalized
                );
                return RegistryAuth::Basic(user.clone(), pass.clone());
            }
        }

        debug!("No credentials found for registry: {}", normalized);
        RegistryAuth::Anonymous
    }

    /// Ask the credential helper `docker-credential-<helper>` for the sign-in to
    /// `registry`. One that has none says so by its exit code. One that does not
    /// answer is ended, not asked again, and noted ([`Self::notice`]).
    fn get_from_helper(&self, helper: &str, registry: &str) -> Option<RegistryAuth> {
        use nanosb_platform::limited::{run, Limits, Stopped};
        let mut silent = self.silent.lock().unwrap_or_else(|e| e.into_inner());
        if silent.as_ref().is_some_and(|(name, _)| name == helper) {
            return None;
        }
        let program = format!("docker-credential-{helper}");
        debug!("Asking {program} for the sign-in to {registry}");
        let mut ask = match &self.helpers_in {
            Some(dir) => std::process::Command::new(dir.join(&program)),
            None => std::process::Command::new(&program),
        };
        ask.arg("get");
        let limits = Limits {
            time: self.helper_wait,
            // It may be waiting for the user, who is asked for a password.
            idle: self.helper_wait,
            memory: 1 << 30,
            output: 1 << 20,
            cut_output: false,
        };
        let answer = match run(ask, registry.as_bytes().to_vec(), limits) {
            Ok(done) if done.status.success() => done.stdout,
            Ok(_) => {
                debug!("{program} has no sign-in for {registry}");
                return None;
            }
            Err(Stopped::Time | Stopped::Idle) => {
                let notice = format!(
                    "The sign-in for {registry} was not used: Docker's credential helper ({program}) did not answer within {} s. Start Docker again, or sign in there again",
                    self.helper_wait.as_secs()
                );
                warn!("{notice}");
                *silent = Some((helper.to_string(), notice));
                return None;
            }
            Err(e) => {
                warn!("{program} was asked for the sign-in to {registry}: {e}");
                return None;
            }
        };
        match serde_json::from_slice::<HelperAnswer>(&answer) {
            // An identity token is used as password with an empty user name.
            Ok(a) if a.username == "<token>" => Some(RegistryAuth::Basic(String::new(), a.secret)),
            Ok(a) => Some(RegistryAuth::Basic(a.username, a.secret)),
            Err(_) => {
                warn!("{program} gave no answer that can be read");
                None
            }
        }
    }

    /// What the user has to know of the sign-ins: a helper that did not answer.
    pub fn notice(&self) -> Option<String> {
        let silent = self.silent.lock().unwrap_or_else(|e| e.into_inner());
        silent.as_ref().map(|(_, notice)| notice.clone())
    }

    /// Check if credentials exist for a registry
    pub fn has_credentials(&self, registry: &str) -> bool {
        let normalized = Self::normalize_registry(registry);
        self.own.get(&normalized).is_some()
            || self.credentials.contains_key(&normalized)
            || self.cred_helpers.contains_key(&normalized)
            || self.default_helper.is_some()
    }

    /// Add credentials manually
    pub fn add_credentials(&mut self, registry: &str, username: String, password: String) {
        let normalized = Self::normalize_registry(registry);
        self.credentials.insert(normalized, (username, password));
    }

    /// List registries with stored credentials
    pub fn list_registries(&self) -> Vec<&str> {
        self.credentials.keys().map(|s| s.as_str()).collect()
    }
}

impl Default for CredentialStore {
    fn default() -> Self {
        Self::load().unwrap_or_else(|_| Self::empty())
    }
}

/// Decode base64 string
fn base64_decode(input: &str) -> std::result::Result<String, Error> {
    // Simple base64 decode without external crate
    let bytes: Vec<u8> = input.bytes().filter(|b| !b.is_ascii_whitespace()).collect();

    let decoded = base64_decode_bytes(&bytes).map_err(|e| {
        warn!("Base64 decode error: {}", e);
        Error::InvalidConfig(format!("Base64 decode error: {}", e))
    })?;

    String::from_utf8(decoded).map_err(|e| {
        warn!("UTF-8 decode error after base64 decode: {}", e);
        Error::InvalidConfig(format!("UTF-8 decode error: {}", e))
    })
}

/// Simple base64 decoder
fn base64_decode_bytes(input: &[u8]) -> std::result::Result<Vec<u8>, &'static str> {
    const DECODE_TABLE: [i8; 128] = [
        -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1,
        -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, 62, -1, -1,
        -1, 63, 52, 53, 54, 55, 56, 57, 58, 59, 60, 61, -1, -1, -1, -1, -1, -1, -1, 0, 1, 2, 3, 4,
        5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18, 19, 20, 21, 22, 23, 24, 25, -1, -1, -1,
        -1, -1, -1, 26, 27, 28, 29, 30, 31, 32, 33, 34, 35, 36, 37, 38, 39, 40, 41, 42, 43, 44, 45,
        46, 47, 48, 49, 50, 51, -1, -1, -1, -1, -1,
    ];

    let mut output = Vec::with_capacity(input.len() * 3 / 4);
    let mut buffer = 0u32;
    let mut bits = 0u8;

    for &byte in input {
        if byte == b'=' {
            break;
        }
        if byte >= 128 {
            return Err("Invalid base64 character");
        }
        let value = DECODE_TABLE[byte as usize];
        if value < 0 {
            return Err("Invalid base64 character");
        }

        buffer = (buffer << 6) | (value as u32);
        bits += 6;

        if bits >= 8 {
            bits -= 8;
            output.push((buffer >> bits) as u8);
            buffer &= (1 << bits) - 1;
        }
    }

    Ok(output)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn test_empty_credential_store() {
        let store = CredentialStore::empty();
        assert_eq!(store.get_auth("ghcr.io"), RegistryAuth::Anonymous);
    }

    #[test]
    fn nanosandboxs_own_login_goes_before_dockers() {
        let dir = TempDir::new().unwrap();
        let (home, docker) = (dir.path(), dir.path().join("docker.json"));
        let text = r#"{"auths":{"https://ghcr.io":{"username":"docker","password":"p"}}}"#;
        std::fs::write(&docker, text).unwrap();
        let load = || CredentialStore::load_from_paths(std::slice::from_ref(&docker)).unwrap();
        let basic = |user: &str| RegistryAuth::Basic(user.into(), "p".into());
        assert_eq!(load().with_own(home).get_auth("ghcr.io"), basic("docker"));
        nanosb_registry_logins::save(home, "ghcr.io", "mine", Some("p")).unwrap();
        nanosb_registry_logins::save(home, "docker.io", "hub", Some("p")).unwrap();
        let store = load().with_own(home);
        assert_eq!(store.get_auth("ghcr.io"), basic("mine"));
        assert_eq!(store.get_auth("https://index.docker.io/v1/"), basic("hub"));
        assert!(store.has_credentials("docker.io"));
        // Never for another registry.
        assert_eq!(store.get_auth("ghcr.io.evil.test"), RegistryAuth::Anonymous);
        // Ones that can't be read leave Docker's.
        let vault = home
            .join(nanosb_registry_logins::FOLDER)
            .join("logins.vault");
        std::fs::write(vault, "x").unwrap();
        assert_eq!(load().with_own(home).get_auth("ghcr.io"), basic("docker"));
    }

    #[test]
    fn test_normalize_registry() {
        assert_eq!(
            CredentialStore::normalize_registry("https://ghcr.io/"),
            "ghcr.io"
        );
        assert_eq!(
            CredentialStore::normalize_registry("index.docker.io/v1"),
            "docker.io"
        );
        assert_eq!(
            CredentialStore::normalize_registry("registry-1.docker.io"),
            "docker.io"
        );
    }

    #[test]
    fn test_base64_decode() {
        // "user:pass" encoded
        let encoded = "dXNlcjpwYXNz";
        let decoded = base64_decode(encoded).unwrap();
        assert_eq!(decoded, "user:pass");
    }

    #[test]
    fn test_add_credentials() {
        let mut store = CredentialStore::empty();
        store.add_credentials("ghcr.io", "user".to_string(), "token".to_string());

        assert!(store.has_credentials("ghcr.io"));
        match store.get_auth("ghcr.io") {
            RegistryAuth::Basic(user, pass) => {
                assert_eq!(user, "user");
                assert_eq!(pass, "token");
            }
            _ => panic!("Expected Basic auth"),
        }
    }

    /// A stand-in for a helper that answers for some registries, and never for the
    /// others.
    #[cfg(unix)]
    #[test]
    fn a_helper_that_does_not_answer_is_not_waited_for_for_ever() {
        use std::os::unix::fs::PermissionsExt;
        let tmp = TempDir::new().unwrap();
        let script = tmp.path().join("docker-credential-t");
        let text = r#"#!/bin/sh
registry=$(cat)
echo "$1 $registry" >> "$0.asked"
case $registry in
  good.io) echo '{"ServerURL":"","Username":"me","Secret":"pw"}' ;;
  token.io) echo '{"Username":"<token>","Secret":"t"}' ;;
  none.io) echo 'credentials not found'; exit 1 ;;
  *) sleep 600 ;;
esac
"#;
        std::fs::write(&script, text).unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        let config = tmp.path().join("config.json");
        std::fs::write(&config, r#"{"credsStore":"t"}"#).unwrap();
        let mut store = CredentialStore::load_from_paths(&[config]).unwrap();
        store.helpers_in = Some(tmp.path().to_path_buf());
        store.add_credentials("silent.io", "stored".into(), "s".into());

        let basic = |user: &str, pass: &str| RegistryAuth::Basic(user.into(), pass.into());
        assert_eq!(store.get_auth("good.io"), basic("me", "pw"));
        assert_eq!(store.get_auth("token.io"), basic("", "t"));
        assert_eq!(store.get_auth("none.io"), RegistryAuth::Anonymous);
        assert_eq!(store.notice(), None);

        store.helper_wait = std::time::Duration::from_secs(1);
        let start = std::time::Instant::now();
        assert_eq!(store.get_auth("other.io"), RegistryAuth::Anonymous);
        assert_eq!(store.get_auth("silent.io"), basic("stored", "s"));
        assert!(start.elapsed() < std::time::Duration::from_secs(20));
        let notice = store.notice().unwrap();
        assert!(notice.contains("other.io") && notice.contains("docker-credential-t"));
        let asked = std::fs::read_to_string(tmp.path().join("docker-credential-t.asked"));
        assert_eq!(
            asked.unwrap(),
            "get good.io\nget token.io\nget none.io\nget other.io\n"
        );
    }

    #[test]
    fn test_load_docker_config() {
        let temp_dir = TempDir::new().unwrap();
        let config_path = temp_dir.path().join("config.json");

        // Write test config with base64-encoded "testuser:testpass"
        std::fs::write(
            &config_path,
            r#"{
            "auths": {
                "ghcr.io": {
                    "auth": "dGVzdHVzZXI6dGVzdHBhc3M="
                }
            }
        }"#,
        )
        .unwrap();

        let store = CredentialStore::load_from_paths(&[config_path]).unwrap();

        match store.get_auth("ghcr.io") {
            RegistryAuth::Basic(user, pass) => {
                assert_eq!(user, "testuser");
                assert_eq!(pass, "testpass");
            }
            _ => panic!("Expected Basic auth"),
        }
    }
}
