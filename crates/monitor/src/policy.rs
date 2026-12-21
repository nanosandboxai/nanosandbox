//! Host policy for activity monitoring: defaults only (design 2026-12-21 §5.3).
//!
//! Whoever launches the sandbox decides what is monitored, through the
//! sandbox's own settings. The host operator (or the node agent / shim) may
//! write `~/.nanosandbox/monitor/policy.yml` to set defaults that apply only
//! where the sandbox leaves a value at its default, and extra redaction
//! patterns. A policy never refuses a sandbox. The old floor fields
//! (`enabled`, `pty`, `require`, `min_max_size_bytes`) still load, are read as
//! defaults, and are reported by [`MonitorPolicy::deprecated_fields`].

use crate::MIN_MAX_SIZE_BYTES;
use runtime_config::MonitorConfig;
use serde::Deserialize;
use std::fmt;
use std::path::{Path, PathBuf};

/// Overrides the location of `policy.yml`.
pub const POLICY_ENV: &str = "NANOSB_MONITOR_POLICY";
/// Layer names a policy may mention in the deprecated `require` list.
pub const SOURCES: [&str; 6] = ["net", "fs", "proc", "exec", "pty", "console"];

/// Default layer settings (`layers:` in the policy file). A layer is only
/// applied where the sandbox's value is still the built-in default.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PolicyLayers {
    pub net: Option<bool>,
    pub fs: Option<bool>,
    pub proc: Option<bool>,
    pub exec: Option<bool>,
    pub pty: Option<bool>,
    pub console: Option<bool>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MonitorPolicy {
    /// Default layer settings.
    #[serde(default)]
    pub layers: PolicyLayers,
    /// Default per-sandbox log cap.
    #[serde(default)]
    pub max_size_bytes: Option<u64>,
    /// Host redaction patterns, applied to every event and terminal output.
    /// Additive: they only remove secrets from the log.
    #[serde(default)]
    pub redact_patterns: Vec<String>,
    /// Deprecated floor field, read as the default for `enabled`.
    #[serde(default)]
    pub enabled: Option<bool>,
    /// Deprecated floor field, read as the default for `layers.pty`.
    #[serde(default)]
    pub pty: Option<bool>,
    /// Deprecated and ignored.
    #[serde(default)]
    pub require: Vec<String>,
    /// Deprecated floor field, read as the default for `max_size_bytes`.
    #[serde(default)]
    pub min_max_size_bytes: Option<u64>,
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

impl MonitorPolicy {
    /// `$NANOSB_MONITOR_POLICY`, else `<monitor_dir>/policy.yml`.
    pub fn path(monitor_dir: &Path) -> PathBuf {
        std::env::var_os(POLICY_ENV)
            .filter(|v| !v.is_empty())
            .map_or_else(|| monitor_dir.join("policy.yml"), PathBuf::from)
    }

    /// `Ok(None)` when there is no policy file. A file that cannot be trusted or
    /// parsed is an error: silently ignoring it would drop its redaction patterns.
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
                    "require: unknown source {s:?} (expected one of {})",
                    SOURCES.join(", ")
                )));
            }
        }
        for (name, v) in [
            ("max_size_bytes", p.max_size_bytes),
            ("min_max_size_bytes", p.min_max_size_bytes),
        ] {
            if let Some(v) = v {
                if v < MIN_MAX_SIZE_BYTES {
                    return Err(PolicyError::Invalid(format!(
                        "{name} must be at least {MIN_MAX_SIZE_BYTES}"
                    )));
                }
            }
        }
        for (i, pat) in p.redact_patterns.iter().enumerate() {
            regex::Regex::new(pat).map_err(|e| {
                PolicyError::Invalid(format!("redact_patterns[{i}] does not compile: {e}"))
            })?;
        }
        Ok(p)
    }

    /// Old floor fields present in the file; the caller logs one deprecation
    /// warning naming them.
    pub fn deprecated_fields(&self) -> Vec<&'static str> {
        let mut out = Vec::new();
        if self.enabled.is_some() {
            out.push("enabled");
        }
        if self.pty.is_some() {
            out.push("pty");
        }
        if !self.require.is_empty() {
            out.push("require");
        }
        if self.min_max_size_bytes.is_some() {
            out.push("min_max_size_bytes");
        }
        out
    }

    /// Fills the sandbox's values that are still at their default from the
    /// policy. Never refuses: the sandbox's own explicit settings win. A
    /// boolean the sandbox set to its default value (`true`) cannot be told
    /// from an unset one, so a policy default of `false` applies to it.
    pub fn apply_defaults(&self, sandbox: &mut MonitorConfig) {
        if self.enabled == Some(false) && sandbox.enabled {
            sandbox.enabled = false;
        }
        let l = &mut sandbox.layers;
        for (dst, src) in [
            (&mut l.net, self.layers.net),
            (&mut l.fs, self.layers.fs),
            (&mut l.proc, self.layers.proc),
            (&mut l.exec, self.layers.exec),
            (&mut l.console, self.layers.console),
        ] {
            if src == Some(false) && *dst {
                *dst = false;
            }
        }
        if l.pty.is_none() {
            l.pty = self.layers.pty.or(self.pty);
        }
        if sandbox.max_size_bytes.is_none() {
            sandbox.max_size_bytes = self.max_size_bytes.or(self.min_max_size_bytes);
        }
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

    #[test]
    fn policy_floor_fields_become_defaults() {
        let p = MonitorPolicy::parse(
            "enabled: true\npty: true\nmin_max_size_bytes: 67108864\nrequire: [proc]\n",
        )
        .unwrap();
        assert_eq!(
            p.deprecated_fields(),
            ["enabled", "pty", "require", "min_max_size_bytes"]
        );
        let mut c = MonitorConfig::default();
        c.layers.proc = false;
        c.layers.pty = Some(false);
        c.max_size_bytes = Some(1 << 30);
        c.enabled = false;
        let before = c.clone();
        p.apply_defaults(&mut c);
        // Nothing is refused or forced: the sandbox's own values stay.
        assert_eq!(c, before);
        assert!(!c.layers.proc && !c.enabled);
        // Unset values take the old floors as defaults.
        let mut d = MonitorConfig::default();
        p.apply_defaults(&mut d);
        assert_eq!(d.layers.pty, Some(true));
        assert_eq!(d.max_size_bytes, Some(67_108_864));
        assert!(d.layers.proc);
    }

    #[test]
    fn policy_default_layers_fill_unset_only() {
        let p = MonitorPolicy::parse(
            "layers: {proc: false, console: false, pty: true}\nmax_size_bytes: 33554432\n",
        )
        .unwrap();
        assert!(p.deprecated_fields().is_empty());
        let mut c = MonitorConfig::default();
        p.apply_defaults(&mut c);
        assert!(!c.layers.proc && !c.layers.console && c.layers.net);
        assert_eq!(c.layers.pty, Some(true));
        assert_eq!(c.max_size_bytes, Some(33_554_432));
        let mut c = MonitorConfig::default();
        c.layers.pty = Some(false);
        c.max_size_bytes = Some(1 << 30);
        p.apply_defaults(&mut c);
        assert_eq!(c.layers.pty, Some(false));
        assert_eq!(c.max_size_bytes, Some(1 << 30));
    }

    #[test]
    fn policy_redact_patterns_still_additive() {
        let p = MonitorPolicy::parse("redact_patterns: ['internal-[0-9]{6}']\n").unwrap();
        assert_eq!(p.redact_patterns, ["internal-[0-9]{6}"]);
        let mut c = MonitorConfig::default();
        let before = c.clone();
        p.apply_defaults(&mut c);
        assert_eq!(c, before, "patterns never change what is monitored");
    }

    #[test]
    fn bad_policies_are_rejected() {
        for bad in [
            "require: [disk]",
            "min_max_size_bytes: 1",
            "max_size_bytes: 1",
            "redact_patterns: ['(']",
            "enabeld: true",
            "layers: {disk: false}",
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
        assert_eq!(
            MonitorPolicy::load(&p).unwrap().unwrap().enabled,
            Some(true)
        );
    }
}
