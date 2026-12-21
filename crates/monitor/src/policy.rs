//! Host policy floor for activity monitoring (design §10).
//!
//! `sandbox.yml` and specs are not trusted to lower monitoring: the file often
//! lives in the repository the agent edits. The host operator (or the node
//! agent / shim) writes `~/.nanosandbox/monitor/policy.yml`; a sandbox may only
//! tighten within it, and a request below the floor is refused at create time.
//!
//! With no policy file there is no floor: a user may opt a sandbox out.

use crate::MIN_MAX_SIZE_BYTES;
use serde::Deserialize;
use std::fmt;
use std::path::{Path, PathBuf};

/// Overrides the location of `policy.yml`.
pub const POLICY_ENV: &str = "NANOSB_MONITOR_POLICY";
/// Sources a policy may require.
pub const SOURCES: [&str; 3] = ["net", "fs", "proc"];

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MonitorPolicy {
    /// Monitoring must stay on: a sandbox may not set `enabled: false`.
    #[serde(default)]
    pub enabled: bool,
    /// Terminal recording must stay on: a sandbox may not set `pty: false`.
    #[serde(default)]
    pub pty: bool,
    /// Sources every sandbox requires, added to its own `require`.
    #[serde(default)]
    pub require: Vec<String>,
    /// Smallest `max_size_bytes` a sandbox may ask for.
    #[serde(default)]
    pub min_max_size_bytes: Option<u64>,
    /// Host redaction patterns, applied to every event and terminal output.
    #[serde(default)]
    pub redact_patterns: Vec<String>,
}

#[derive(Debug)]
pub enum PolicyError {
    Read(PathBuf, std::io::Error),
    /// Owned by someone else, or writable by others: it could be swapped.
    Permissions(PathBuf),
    Parse(String),
    Invalid(String),
}

impl fmt::Display for PolicyError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Read(p, e) => write!(f, "cannot read {}: {e}", p.display()),
            Self::Permissions(p) => write!(
                f,
                "{} must be owned by you and not writable by others (chmod 600)",
                p.display()
            ),
            Self::Parse(e) => write!(f, "invalid monitor policy: {e}"),
            Self::Invalid(e) => write!(f, "invalid monitor policy: {e}"),
        }
    }
}

impl std::error::Error for PolicyError {}

/// What a sandbox asked for, after its own defaults.
#[derive(Debug, Clone, Copy)]
pub struct Requested<'a> {
    pub enabled: bool,
    pub pty: bool,
    pub max_size_bytes: u64,
    pub require: &'a [String],
}

/// Why a sandbox request is below the host floor.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FloorViolation {
    MonitoringRequired,
    PtyRequired,
    MaxSizeBelowFloor { min: u64, requested: u64 },
}

impl fmt::Display for FloorViolation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::MonitoringRequired => f.write_str(
                "host monitor policy requires activity monitoring; the sandbox may not disable it",
            ),
            Self::PtyRequired => f.write_str(
                "host monitor policy requires terminal recording; the sandbox may not disable it",
            ),
            Self::MaxSizeBelowFloor { min, requested } => write!(
                f,
                "monitor.max_size_bytes {requested} is below the host policy minimum {min}"
            ),
        }
    }
}

impl MonitorPolicy {
    /// `$NANOSB_MONITOR_POLICY`, else `<monitor_dir>/policy.yml`.
    pub fn path(monitor_dir: &Path) -> PathBuf {
        std::env::var_os(POLICY_ENV)
            .filter(|v| !v.is_empty())
            .map_or_else(|| monitor_dir.join("policy.yml"), PathBuf::from)
    }

    /// `Ok(None)` when there is no policy file. A file that cannot be trusted or
    /// parsed is an error: silently ignoring it would remove the floor.
    pub fn load(path: &Path) -> Result<Option<Self>, PolicyError> {
        let mut file = match std::fs::File::open(path) {
            Ok(f) => f,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(PolicyError::Read(path.to_owned(), e)),
        };
        let meta = file
            .metadata()
            .map_err(|e| PolicyError::Read(path.to_owned(), e))?;
        check_permissions(&meta, path)?;
        let mut text = String::new();
        std::io::Read::read_to_string(&mut file, &mut text)
            .map_err(|e| PolicyError::Read(path.to_owned(), e))?;
        Self::parse(&text).map(Some)
    }

    pub fn parse(text: &str) -> Result<Self, PolicyError> {
        let p: Self = serde_yaml::from_str(text).map_err(|e| PolicyError::Parse(e.to_string()))?;
        for s in &p.require {
            if !SOURCES.contains(&s.as_str()) {
                return Err(PolicyError::Invalid(format!(
                    "require: unknown source {s:?} (expected net, fs or proc)"
                )));
            }
        }
        if let Some(min) = p.min_max_size_bytes {
            if min < MIN_MAX_SIZE_BYTES {
                return Err(PolicyError::Invalid(format!(
                    "min_max_size_bytes must be at least {MIN_MAX_SIZE_BYTES}"
                )));
            }
        }
        for (i, pat) in p.redact_patterns.iter().enumerate() {
            regex::Regex::new(pat).map_err(|e| {
                PolicyError::Invalid(format!("redact_patterns[{i}] does not compile: {e}"))
            })?;
        }
        Ok(p)
    }

    /// Refuses a request below the floor.
    pub fn check(&self, req: &Requested<'_>) -> Result<(), FloorViolation> {
        if self.enabled && !req.enabled {
            return Err(FloorViolation::MonitoringRequired);
        }
        if self.pty && req.enabled && !req.pty {
            return Err(FloorViolation::PtyRequired);
        }
        if let Some(min) = self.min_max_size_bytes {
            if req.enabled && req.max_size_bytes < min {
                return Err(FloorViolation::MaxSizeBelowFloor {
                    min,
                    requested: req.max_size_bytes,
                });
            }
        }
        Ok(())
    }

    /// The sandbox's required sources plus the policy's, without duplicates.
    pub fn require_union(&self, spec: &[String]) -> Vec<String> {
        let mut out: Vec<String> = spec.to_vec();
        for s in &self.require {
            if !out.contains(s) {
                out.push(s.clone());
            }
        }
        out
    }
}

#[cfg(unix)]
fn check_permissions(meta: &std::fs::Metadata, path: &Path) -> Result<(), PolicyError> {
    use std::os::unix::fs::MetadataExt;
    // SAFETY: geteuid has no preconditions and cannot fail.
    let me = unsafe { libc::geteuid() };
    if meta.uid() != me || meta.mode() & 0o022 != 0 {
        return Err(PolicyError::Permissions(path.to_owned()));
    }
    Ok(())
}

#[cfg(not(unix))]
fn check_permissions(_: &std::fs::Metadata, _: &Path) -> Result<(), PolicyError> {
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn req(enabled: bool, pty: bool, max: u64) -> Requested<'static> {
        Requested {
            enabled,
            pty,
            max_size_bytes: max,
            require: &[],
        }
    }

    #[test]
    fn no_floor_allows_opting_out() {
        let p = MonitorPolicy::default();
        assert!(p.check(&req(false, false, 0)).is_ok());
    }

    #[test]
    fn a_floor_refuses_weakening() {
        let p = MonitorPolicy::parse(
            "enabled: true\npty: true\nmin_max_size_bytes: 67108864\nrequire: [net]\n",
        )
        .unwrap();
        assert_eq!(
            p.check(&req(false, true, 1 << 30)),
            Err(FloorViolation::MonitoringRequired)
        );
        assert_eq!(
            p.check(&req(true, false, 1 << 30)),
            Err(FloorViolation::PtyRequired)
        );
        assert!(matches!(
            p.check(&req(true, true, 16 << 20)),
            Err(FloorViolation::MaxSizeBelowFloor { .. })
        ));
        assert!(p.check(&req(true, true, 1 << 30)).is_ok());
        assert_eq!(
            p.require_union(&["proc".into(), "net".into()]),
            ["proc", "net"]
        );
    }

    #[test]
    fn bad_policies_are_rejected() {
        for bad in [
            "require: [disk]",
            "min_max_size_bytes: 1",
            "redact_patterns: ['(']",
            "enabeld: true",
        ] {
            assert!(MonitorPolicy::parse(bad).is_err(), "{bad}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn missing_is_none_and_writable_is_refused() {
        use std::os::unix::fs::PermissionsExt;
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("policy.yml");
        assert!(MonitorPolicy::load(&p).unwrap().is_none());
        std::fs::write(&p, "enabled: true\n").unwrap();
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o666)).unwrap();
        assert!(matches!(
            MonitorPolicy::load(&p),
            Err(PolicyError::Permissions(_))
        ));
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o600)).unwrap();
        assert!(MonitorPolicy::load(&p).unwrap().unwrap().enabled);
    }
}
