//! The `hello` handshake: version + capability negotiation.
//!
//! Every connection begins with a `hello`. The helper replies with the agreed
//! protocol version and the **capability list** it implements. Clients must
//! check capabilities before calling an optional verb — this is what makes
//! "don't ship a half-implemented verb set" (R1) enforceable.

use serde::{Deserialize, Serialize};

/// A protocol capability. Clients gate optional verbs on these.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Capability {
    /// create/start/stop/kill/remove/get/list/modify/drain/touch/ping.
    Lifecycle,
    /// exec / exec_stream / shell / attach.
    Exec,
    /// fs/* verbs.
    Fs,
    /// logs (+ follow + cursor).
    Logs,
    /// metrics / metrics_stream.
    Metrics,
    /// volumes/* verbs.
    Volumes,
    /// secrets/* verbs.
    Secrets,
    /// snapshot/* verbs.
    Snapshots,
    /// pause/resume verbs.
    Pause,
    /// restart verb (in-process reboot / helper-served start).
    Restart,
    /// publish TCP/UDP ports + policy passthrough.
    Networking,
    /// labels + handles.
    Handles,
    /// ephemeral sandboxes.
    Ephemeral,
    /// Reserved; never advertised. Kill accepts only SIGTERM/SIGKILL.
    Signal,
    /// blocking wait verb.
    Wait,
    /// exec_stream with a PTY + live stdin/resize frames.
    ExecPty,
    /// image_list / image_pull / image_remove / image_prune (OCI image cache).
    /// Advertised by the `nanosb-runtime` helper only; per-sandbox supervisors
    /// never advertise it.
    Images,
    /// `fs_write_stream` through the `nanosb-runtime` helper relays the
    /// client's `fs_data` frames (uploads through a 0.3.0 helper hang).
    /// Advertised by the helper only.
    FsWriteRelay,
    /// The `nanosb-runtime` helper serves `volume_create` / `volume_list` /
    /// `volume_get` / `volume_remove` without a sandbox `name`, from the host
    /// registry (older helpers answer "sandbox name is required").
    /// Advertised by the helper only.
    HostVolumes,
}

impl Capability {
    /// Every capability understood by this protocol version.
    pub fn all() -> &'static [Capability] {
        &[
            Capability::Lifecycle,
            Capability::Exec,
            Capability::Fs,
            Capability::Logs,
            Capability::Metrics,
            Capability::Volumes,
            Capability::Secrets,
            Capability::Snapshots,
            Capability::Pause,
            Capability::Restart,
            Capability::Networking,
            Capability::Handles,
            Capability::Ephemeral,
            Capability::Signal,
            Capability::Wait,
            Capability::ExecPty,
            Capability::Images,
            Capability::FsWriteRelay,
            Capability::HostVolumes,
        ]
    }

    /// Whether this capability is advertised only to a client that sent
    /// `accept_unknown_capabilities: true`. Rust clients up to and including
    /// 0.3.0 (the `nanosb` CLI/TUI, the Rust SDK) reject a capability string
    /// they do not know in `hello_ok`; every capability added after 0.3.0 is
    /// therefore withheld from a hello that did not opt in.
    pub fn requires_opt_in(self) -> bool {
        matches!(
            self,
            Capability::Images | Capability::FsWriteRelay | Capability::HostVolumes
        )
    }

    /// Stable wire string.
    pub fn as_str(self) -> &'static str {
        match self {
            Capability::Lifecycle => "lifecycle",
            Capability::Exec => "exec",
            Capability::Fs => "fs",
            Capability::Logs => "logs",
            Capability::Metrics => "metrics",
            Capability::Volumes => "volumes",
            Capability::Secrets => "secrets",
            Capability::Snapshots => "snapshots",
            Capability::Pause => "pause",
            Capability::Restart => "restart",
            Capability::Networking => "networking",
            Capability::Handles => "handles",
            Capability::Ephemeral => "ephemeral",
            Capability::Signal => "signal",
            Capability::Wait => "wait",
            Capability::ExecPty => "exec_pty",
            Capability::Images => "images",
            Capability::FsWriteRelay => "fs_write_relay",
            Capability::HostVolumes => "host_volumes",
        }
    }
}

/// Client -> helper: the opening frame.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HelloRequest {
    /// Client identity, e.g. `"nanosb-client"`, `"nanosb-sdk-python"`.
    pub client: String,
    /// Client version string (informational).
    #[serde(default)]
    pub sdk_version: String,
    /// Inclusive lower bound of protocol versions the client understands.
    pub protocol_min: String,
    /// Inclusive upper bound of protocol versions the client understands.
    pub protocol_max: String,
    /// The client ignores capability strings it does not know, so the helper
    /// may advertise capabilities added after 0.3.0
    /// ([`Capability::requires_opt_in`]). Absent (older clients) means
    /// `false`: those clients reject unknown capabilities and get the 0.3.0
    /// list. Additive; never changes the protocol version.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub accept_unknown_capabilities: bool,
}

impl HelloRequest {
    pub fn new(client: impl Into<String>, protocol: &str) -> Self {
        Self {
            client: client.into(),
            sdk_version: env!("CARGO_PKG_VERSION").to_string(),
            protocol_min: protocol.to_string(),
            protocol_max: protocol.to_string(),
            // This crate's `HelloResponse` drops unknown capabilities.
            accept_unknown_capabilities: true,
        }
    }

    /// The capabilities to advertise to this client out of `offered`:
    /// everything when it opted in to unknown capabilities, else only those
    /// a 0.3.0 client knows.
    pub fn negotiate(&self, offered: &[Capability]) -> Vec<Capability> {
        offered
            .iter()
            .copied()
            .filter(|c| self.accept_unknown_capabilities || !c.requires_opt_in())
            .collect()
    }

    /// Whether this client's range intersects a single server version.
    pub fn accepts(&self, server: &str) -> bool {
        version_in_range(server, &self.protocol_min, &self.protocol_max)
    }
}

/// Helper -> client: the negotiated result.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HelloResponse {
    /// The protocol version both sides will speak.
    pub protocol: String,
    /// Helper build version (informational).
    pub helper_version: String,
    /// Verbs the helper implements. Unknown capability strings (from a newer
    /// helper) are ignored when parsing, so adding a capability never breaks
    /// clients built from this version on.
    #[serde(deserialize_with = "known_capabilities")]
    pub capabilities: Vec<Capability>,
}

/// Parse a capability list, dropping strings this version does not know.
fn known_capabilities<'de, D>(de: D) -> Result<Vec<Capability>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let names: Vec<String> = Vec::deserialize(de)?;
    Ok(names
        .iter()
        .filter_map(|n| Capability::all().iter().find(|c| c.as_str() == n).copied())
        .collect())
}

impl HelloResponse {
    pub fn supports(&self, cap: Capability) -> bool {
        self.capabilities.contains(&cap)
    }
}

/// Compare dotted numeric versions. Returns true when `v` is within
/// `[min, max]` inclusive. Non-numeric segments compare lexically.
pub fn version_in_range(v: &str, min: &str, max: &str) -> bool {
    cmp_version(v, min) != std::cmp::Ordering::Less
        && cmp_version(v, max) != std::cmp::Ordering::Greater
}

/// Compare two dotted versions segment by segment.
pub fn cmp_version(a: &str, b: &str) -> std::cmp::Ordering {
    let pa: Vec<&str> = a.split('.').collect();
    let pb: Vec<&str> = b.split('.').collect();
    for i in 0..pa.len().max(pb.len()) {
        let sa = pa.get(i).copied().unwrap_or("0");
        let sb = pb.get(i).copied().unwrap_or("0");
        let ord = match (sa.parse::<u64>(), sb.parse::<u64>()) {
            (Ok(x), Ok(y)) => x.cmp(&y),
            _ => sa.cmp(sb),
        };
        if ord != std::cmp::Ordering::Equal {
            return ord;
        }
    }
    std::cmp::Ordering::Equal
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cmp::Ordering;

    #[test]
    fn version_compare_is_numeric() {
        assert_eq!(cmp_version("1.10.0", "1.9.0"), Ordering::Greater);
        assert_eq!(cmp_version("1.0.0", "1.0.0"), Ordering::Equal);
        assert_eq!(cmp_version("1.0.0", "1.0.1"), Ordering::Less);
        assert_eq!(cmp_version("1", "1.0.0"), Ordering::Equal);
    }

    #[test]
    fn range_intersects() {
        assert!(version_in_range("1.0.0", "1.0.0", "1.2.0"));
        assert!(!version_in_range("1.3.0", "1.0.0", "1.2.0"));
        assert!(HelloRequest::new("c", "1.0.0").accepts("1.0.0"));
    }

    #[test]
    fn new_capabilities_round_trip_on_the_wire() {
        for (cap, wire) in [
            (Capability::Restart, "restart"),
            (Capability::Pause, "pause"),
        ] {
            assert_eq!(cap.as_str(), wire);
            assert_eq!(
                serde_json::from_str::<Capability>(&format!("\"{wire}\"")).unwrap(),
                cap
            );
            assert!(Capability::all().contains(&cap));
        }
    }

    #[test]
    fn unknown_capabilities_are_ignored() {
        // A newer helper advertising capabilities this client does not know
        // must still negotiate; the unknown ones are dropped.
        let hello: HelloResponse = serde_json::from_str(
            r#"{"protocol":"1.0.0","helper_version":"9.9.9","capabilities":["lifecycle","teleport","images","x_future"]}"#,
        )
        .unwrap();
        assert_eq!(
            hello.capabilities,
            vec![Capability::Lifecycle, Capability::Images]
        );
        // Serialization of known capabilities is unchanged.
        assert_eq!(
            serde_json::to_string(&hello).unwrap(),
            r#"{"protocol":"1.0.0","helper_version":"9.9.9","capabilities":["lifecycle","images"]}"#
        );
        // Also through the tagged `hello_ok` frame clients actually read.
        let frame: crate::Response = serde_json::from_str(
            r#"{"type":"hello_ok","protocol":"1.0.0","helper_version":"9","capabilities":["exec","teleport"]}"#,
        )
        .unwrap();
        assert!(
            matches!(frame, crate::Response::HelloOk(h) if h.capabilities == vec![Capability::Exec])
        );
    }

    #[test]
    fn images_capability_is_on_the_wire() {
        assert_eq!(Capability::Images.as_str(), "images");
        assert_eq!(
            serde_json::from_str::<Capability>("\"images\"").unwrap(),
            Capability::Images
        );
        assert!(Capability::all().contains(&Capability::Images));
    }

    #[test]
    fn opt_in_capabilities_are_withheld_from_old_clients() {
        // A pre-0.3.1 client's hello has no `accept_unknown_capabilities`.
        let old: HelloRequest = serde_json::from_str(
            r#"{"client":"nanosb-client","sdk_version":"0.3.0","protocol_min":"1.0.0","protocol_max":"1.0.0"}"#,
        )
        .unwrap();
        assert!(!old.accept_unknown_capabilities);
        let offered = [Capability::Lifecycle, Capability::Images];
        assert_eq!(old.negotiate(&offered), vec![Capability::Lifecycle]);

        // Clients built from this crate opt in and see everything.
        let new = HelloRequest::new("nanosb-client", "1.0.0");
        assert!(new.accept_unknown_capabilities);
        assert_eq!(new.negotiate(&offered), offered.to_vec());
        let wire = serde_json::to_string(&new).unwrap();
        assert!(
            wire.contains(r#""accept_unknown_capabilities":true"#),
            "{wire}"
        );

        // Every capability a 0.3.0 client knew is still sent to it.
        for c in Capability::all() {
            let added_after_0_3_0 = matches!(
                c,
                Capability::Images | Capability::FsWriteRelay | Capability::HostVolumes
            );
            assert_eq!(c.requires_opt_in(), added_after_0_3_0, "{c:?}");
        }
        assert_eq!(Capability::FsWriteRelay.as_str(), "fs_write_relay");
        assert_eq!(Capability::HostVolumes.as_str(), "host_volumes");
    }

    #[test]
    fn capability_all_is_unique() {
        let mut seen = std::collections::HashSet::new();
        for c in Capability::all() {
            assert!(seen.insert(c.as_str()), "duplicate {}", c.as_str());
        }
    }
}
