//! The sandbox's workload user, as the guest init sees it.
//!
//! The host writes `/.nanosb_user.json` (`{"uid": .., "gid": ..}`) into the
//! guest rootfs when the spec sets a `user`; the init blob drops the workload
//! to it. A root exec agent (resident, e.g. with Docker) reads the same file to
//! run a session as that user on request.

/// Where the host writes the workload user's numeric ids.
pub const WORKLOAD_USER_FILE: &str = "/.nanosb_user.json";

/// `(uid, gid)` from the workload-user file. `gid` defaults to `uid` when the
/// file names none. Ids may be JSON numbers or numeric strings.
pub fn parse_workload_user(body: &str) -> Option<(u32, u32)> {
    let v: serde_json::Value = serde_json::from_str(body).ok()?;
    let id = |key: &str| -> Option<u32> {
        match v.get(key)? {
            serde_json::Value::Number(n) => n.as_u64().and_then(|n| u32::try_from(n).ok()),
            serde_json::Value::String(s) => s.trim().parse().ok(),
            _ => None,
        }
    };
    let uid = id("uid")?;
    Some((uid, id("gid").unwrap_or(uid)))
}

/// Whether the exec channel serves as the workload user by default.
///
/// With no workload command the agent itself is the sandbox's workload, so
/// everything it does for the host (commands, terminals, file operations) is
/// the workload user's. Beside a workload command, or with Docker (the agent
/// runs dockerd), the agent is a root service and so are its sessions.
pub fn serves_as_workload(has_command: bool, docker: bool) -> bool {
    !has_command && !docker
}

/// Whether one exec request runs as the workload user. `by_default` is
/// [`serves_as_workload`]; `workload_user` and `agent_identity` are the
/// request's own flags. Asking for both gets the workload user.
pub fn runs_as_workload(by_default: bool, workload_user: bool, agent_identity: bool) -> bool {
    workload_user || (by_default && !agent_identity)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_numbers_and_numeric_strings() {
        assert_eq!(
            parse_workload_user(r#"{"uid":501,"gid":"20"}"#),
            Some((501, 20))
        );
        assert_eq!(parse_workload_user(r#"{"uid":"1000"}"#), Some((1000, 1000)));
        assert_eq!(parse_workload_user(r#"{"gid":20}"#), None);
        assert_eq!(parse_workload_user(r#"{"uid":"dev"}"#), None);
        assert_eq!(parse_workload_user("not json"), None);
        // A non-scalar id is neither a number nor a string.
        assert_eq!(parse_workload_user(r#"{"uid":{"n":1}}"#), None);
        assert_eq!(parse_workload_user(r#"{"uid":true}"#), None);
        // gid falls back to uid when it is unusable.
        assert_eq!(parse_workload_user(r#"{"uid":7,"gid":null}"#), Some((7, 7)));
        // An id beyond u32 is rejected.
        assert_eq!(parse_workload_user(r#"{"uid":4294967296}"#), None);
    }

    #[test]
    fn the_channel_is_the_workload_users_without_a_command_or_docker() {
        assert!(serves_as_workload(false, false));
        assert!(!serves_as_workload(true, false));
        assert!(!serves_as_workload(false, true));
        assert!(!serves_as_workload(true, true));
    }

    #[test]
    fn a_request_can_ask_for_either_identity() {
        // (by default, workload_user, agent_identity) -> workload user?
        for (d, w, a, want) in [
            (true, false, false, true),
            (true, false, true, false),
            (true, true, true, true),
            (false, false, false, false),
            (false, true, false, true),
            (false, false, true, false),
        ] {
            assert_eq!(runs_as_workload(d, w, a), want, "{d} {w} {a}");
        }
    }
}
