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

/// The user recorded in [`WORKLOAD_USER_FILE`], from reading it. No file means
/// no workload user, unless one is `configured`; a file that cannot be read or
/// understood is an error, never root.
pub fn recorded_user(
    file: std::io::Result<String>,
    configured: bool,
) -> Result<Option<(u32, u32)>, String> {
    let unknown = |why: String| format!("the sandbox's user is unknown: {why}");
    match file {
        Ok(body) => parse_workload_user(&body)
            .map(Some)
            .ok_or_else(|| unknown(format!("bad {WORKLOAD_USER_FILE}"))),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound && !configured => Ok(None),
        Err(e) => Err(unknown(format!("{WORKLOAD_USER_FILE}: {e}"))),
    }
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
    fn an_unknown_user_is_an_error_not_root() {
        let missing = || Err(std::io::Error::from(std::io::ErrorKind::NotFound));
        assert_eq!(
            recorded_user(Ok(r#"{"uid":5}"#.into()), true),
            Ok(Some((5, 5)))
        );
        assert_eq!(recorded_user(missing(), false), Ok(None));
        assert!(recorded_user(missing(), true).is_err());
        assert!(recorded_user(Ok("{".into()), false).is_err());
        let denied = Err(std::io::Error::from(std::io::ErrorKind::PermissionDenied));
        assert!(recorded_user(denied, false).is_err());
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
