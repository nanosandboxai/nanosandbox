//! `~/.nanosandbox/monitor/export.yml`: where the host operator sends the record.

use serde::Deserialize;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use url::Url;

/// Overrides the location of `export.yml`.
pub const CONFIG_ENV: &str = "NANOSB_MONITOR_EXPORT";
pub const DEFAULT_POLL_SECS: u64 = 30;

#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    #[error("no export configuration at {0}")]
    Missing(PathBuf),
    #[error("cannot read {path}: {source}")]
    Read {
        path: PathBuf,
        source: std::io::Error,
    },
    #[error("{0} must be owned by you and not writable by others (chmod 600)")]
    Permissions(PathBuf),
    #[error("invalid export configuration: {0}")]
    Parse(String),
    #[error("object_store.{field}: {reason}")]
    Invalid { field: &'static str, reason: String },
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExportConfig {
    /// Added to every exported record.
    #[serde(default)]
    pub labels: BTreeMap<String, String>,
    pub object_store: Option<ObjectStoreConfig>,
    /// Also archive `pty-*.log` terminal recordings.
    #[serde(default)]
    pub include_pty: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ObjectStoreConfig {
    /// `s3://bucket/prefix`, `gs://bucket/prefix` or `az://container/prefix`.
    pub url: String,
    /// AWS region (`s3` only).
    pub region: Option<String>,
    /// Storage account name (`az` only).
    pub account: Option<String>,
    /// Custom endpoint for S3-compatible stores and emulators.
    pub endpoint: Option<String>,
    /// Allow plain http to an endpoint that is not loopback.
    #[serde(default)]
    pub insecure: bool,
    #[serde(default = "default_poll")]
    pub poll_secs: u64,
}

fn default_poll() -> u64 {
    DEFAULT_POLL_SECS
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Provider {
    S3,
    Gcs,
    Azure,
}

fn invalid(field: &'static str, reason: impl Into<String>) -> ConfigError {
    ConfigError::Invalid {
        field,
        reason: reason.into(),
    }
}

impl ExportConfig {
    /// `$NANOSB_MONITOR_EXPORT`, else `<monitor_dir>/export.yml`.
    pub fn path(monitor_dir: &Path) -> PathBuf {
        std::env::var_os(CONFIG_ENV)
            .filter(|v| !v.is_empty())
            .map_or_else(|| monitor_dir.join("export.yml"), PathBuf::from)
    }

    pub fn load(path: &Path) -> Result<Self, ConfigError> {
        let read = |source: std::io::Error| match source.kind() {
            std::io::ErrorKind::NotFound => ConfigError::Missing(path.to_owned()),
            _ => ConfigError::Read {
                path: path.to_owned(),
                source,
            },
        };
        let mut file = std::fs::File::open(path).map_err(read)?;
        // Checked on the open file, so it cannot be swapped in between.
        check_permissions(&file.metadata().map_err(read)?, path)?;
        let mut text = String::new();
        std::io::Read::read_to_string(&mut file, &mut text).map_err(read)?;
        Self::parse(&text)
    }

    pub fn parse(text: &str) -> Result<Self, ConfigError> {
        let cfg: Self =
            serde_yaml::from_str(text).map_err(|e| ConfigError::Parse(e.to_string()))?;
        if let Some(o) = &cfg.object_store {
            o.validate()?;
        }
        Ok(cfg)
    }
}

#[cfg(unix)]
fn check_permissions(meta: &std::fs::Metadata, path: &Path) -> Result<(), ConfigError> {
    use std::os::unix::fs::MetadataExt;
    // SAFETY: geteuid has no preconditions and cannot fail.
    let me = unsafe { libc::geteuid() };
    if meta.uid() != me || meta.mode() & 0o022 != 0 {
        return Err(ConfigError::Permissions(path.to_owned()));
    }
    Ok(())
}

#[cfg(not(unix))]
fn check_permissions(_: &std::fs::Metadata, _: &Path) -> Result<(), ConfigError> {
    Ok(())
}

impl ObjectStoreConfig {
    /// `(provider, bucket or container, key prefix)`.
    pub fn target(&self) -> Result<(Provider, String, String), ConfigError> {
        // The URL is never echoed: it may be the place someone put a secret.
        let url = Url::parse(&self.url).map_err(|e| invalid("url", e.to_string()))?;
        let provider = match url.scheme() {
            "s3" => Provider::S3,
            "gs" => Provider::Gcs,
            "az" => Provider::Azure,
            _ => return Err(invalid("url", "must start with s3://, gs:// or az://")),
        };
        if !url.username().is_empty() || url.password().is_some() {
            return Err(invalid("url", "must not contain credentials"));
        }
        if url.query().is_some() || url.fragment().is_some() || url.port().is_some() {
            return Err(invalid(
                "url",
                "must be only scheme, bucket and prefix (pass a SAS token in the environment)",
            ));
        }
        let bucket = url
            .host_str()
            .filter(|h| !h.is_empty())
            .ok_or_else(|| invalid("url", "has no bucket or container name"))?;
        Ok((
            provider,
            bucket.to_owned(),
            url.path().trim_matches('/').to_owned(),
        ))
    }

    /// Whether plain http is acceptable for the configured endpoint.
    pub fn allow_http(&self) -> bool {
        self.endpoint
            .as_deref()
            .and_then(|e| Url::parse(e).ok())
            .is_some_and(|u| u.scheme() == "http" && (self.insecure || is_loopback(&u)))
    }

    fn validate(&self) -> Result<(), ConfigError> {
        let (provider, ..) = self.target()?;
        if self.region.is_some() && provider != Provider::S3 {
            return Err(invalid("region", "is only used with s3://"));
        }
        if self.account.is_some() && provider != Provider::Azure {
            return Err(invalid("account", "is only used with az://"));
        }
        if self.poll_secs == 0 {
            return Err(invalid("poll_secs", "must be at least 1"));
        }
        if let Some(e) = &self.endpoint {
            let u = Url::parse(e).map_err(|e| invalid("endpoint", e.to_string()))?;
            if !u.username().is_empty() || u.password().is_some() || u.query().is_some() {
                return Err(invalid("endpoint", "must not contain credentials"));
            }
            match u.scheme() {
                "https" => {}
                "http" if self.allow_http() => {}
                "http" => {
                    return Err(invalid(
                        "endpoint",
                        "plain http is only allowed to loopback (set insecure: true to override)",
                    ))
                }
                _ => return Err(invalid("endpoint", "must be an http(s) URL")),
            }
        }
        Ok(())
    }
}

fn is_loopback(u: &Url) -> bool {
    match u.host() {
        Some(url::Host::Ipv4(a)) => a.is_loopback(),
        Some(url::Host::Ipv6(a)) => a.is_loopback(),
        Some(url::Host::Domain(d)) => d == "localhost",
        None => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn store(body: &str) -> Result<ObjectStoreConfig, ConfigError> {
        let indented: String = body.lines().map(|l| format!("  {l}\n")).collect();
        ExportConfig::parse(&format!("object_store:\n{indented}")).map(|c| c.object_store.unwrap())
    }

    #[test]
    fn all_three_providers_parse() {
        for (url, want) in [
            ("s3://b/a/p/", Provider::S3),
            ("gs://b/a/p", Provider::Gcs),
            ("az://b/a/p", Provider::Azure),
        ] {
            let c = store(&format!("url: {url}")).unwrap();
            assert_eq!(c.target().unwrap(), (want, "b".into(), "a/p".into()));
            assert_eq!(c.poll_secs, DEFAULT_POLL_SECS);
        }
    }

    #[test]
    fn credentials_in_the_url_are_rejected_and_not_echoed() {
        for url in [
            "s3://KEY:SECRETVAL@bucket/p",
            "az://container/p?sig=SECRETVAL",
            "gs://bucket/p#SECRETVAL",
        ] {
            let e = store(&format!("url: \"{url}\"")).unwrap_err().to_string();
            assert!(!e.contains("SECRETVAL"), "{e}");
        }
    }

    #[test]
    fn bad_shapes_are_rejected() {
        for body in [
            "url: https://bucket/p",
            "url: file:///tmp/x",
            "url: s3://b\naccount: a",
            "url: gs://b\nregion: r",
            "url: s3://b\npoll_secs: 0",
            "url: s3://b\naccess_key: x",
        ] {
            assert!(store(body).is_err(), "{body}");
        }
        // Sinks that do not exist yet fail loudly instead of doing nothing.
        assert!(ExportConfig::parse("otlp: { endpoint: https://x }").is_err());
    }

    #[test]
    fn plain_http_needs_loopback_or_insecure() {
        let ok = |e: &str, ins: bool| {
            store(&format!("url: s3://b\nendpoint: {e}\ninsecure: {ins}")).is_ok()
        };
        assert!(ok("http://127.0.0.1:9000", false));
        assert!(ok("http://localhost:9000", false));
        assert!(ok("http://[::1]:9000", false));
        assert!(!ok("http://127.0.0.1.evil.example", false));
        assert!(!ok("http://minio.lan:9000", false));
        assert!(ok("http://minio.lan:9000", true));
        assert!(ok("https://minio.lan:9000", false));
    }

    #[cfg(unix)]
    #[test]
    fn a_config_others_can_write_is_refused() {
        use std::os::unix::fs::PermissionsExt;
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("export.yml");
        assert!(matches!(
            ExportConfig::load(&p),
            Err(ConfigError::Missing(_))
        ));
        std::fs::write(&p, "object_store: { url: s3://b }").unwrap();
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o620)).unwrap();
        assert!(matches!(
            ExportConfig::load(&p),
            Err(ConfigError::Permissions(_))
        ));
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o600)).unwrap();
        assert!(ExportConfig::load(&p).is_ok());
    }
}
