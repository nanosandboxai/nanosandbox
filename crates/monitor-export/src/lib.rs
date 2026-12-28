//! Exports the redacted activity log to places outside the sandbox directory.
//!
//! - Reads only what `nanosb-monitor` wrote, so no sink can receive anything
//!   the redacted log does not contain.
//! - Never writes inside a sandbox directory. Progress is kept in cursors under
//!   `~/.nanosandbox/monitor/`.
//! - Destinations come from the host operator's `export.yml`, never from a
//!   sandbox's own configuration.
//!
//! Exported strings (paths, arguments, host names) were chosen by the guest.
//! Treat them as untrusted input in downstream tools.

pub mod archive;
pub mod config;
pub mod cursor;
pub mod features;
pub mod ocsf;
pub mod segment;
pub mod sinks;
pub mod store;
pub mod verify;

pub use archive::{Archiver, PassOptions, PassReport};
pub use config::{ConfigError, ExportConfig, ObjectStoreConfig};
pub use cursor::{Cursor, MonitorHome};
pub use features::{extract as extract_features, RunFeatures};
pub use ocsf::{to_ocsf, OcsfContext, OCSF_VERSION};
pub use sinks::{ocsf_file, otlp_for_sandbox, prometheus, run_metrics_rows};
pub use verify::{verify_archive, ArchiveProblem, ArchiveReport};

use sha2::{Digest, Sha256};

pub(crate) fn sha_hex(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}

#[derive(Debug, thiserror::Error)]
pub enum ExportError {
    #[error(transparent)]
    Config(#[from] ConfigError),
    #[error("{context}: {source}")]
    Io {
        context: String,
        source: std::io::Error,
    },
    /// Message only: the original error may carry a signed URL.
    #[error("cloud storage: {0}")]
    Store(String),
    #[error("{0}")]
    Other(String),
}

impl ExportError {
    pub(crate) fn io(context: impl Into<String>, source: std::io::Error) -> Self {
        Self::Io {
            context: context.into(),
            source,
        }
    }
}

impl From<object_store::Error> for ExportError {
    fn from(e: object_store::Error) -> Self {
        Self::Store(strip_queries(&e.to_string()))
    }
}

/// Removes every URL query string: it can hold a SAS token or a signature.
fn strip_queries(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut skipping = false;
    for c in s.chars() {
        if skipping && (c.is_whitespace() || matches!(c, '"' | '\'' | ')' | '>' | ',')) {
            skipping = false;
        }
        if !skipping {
            out.push(c);
        }
        if c == '?' && !skipping {
            out.push_str("[removed]");
            skipping = true;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn query_strings_never_survive_in_errors() {
        let s = strip_queries("GET (https://a.blob.core.windows.net/c?sv=1&sig=SECRET) failed");
        assert_eq!(
            s,
            "GET (https://a.blob.core.windows.net/c?[removed]) failed"
        );
    }
}
