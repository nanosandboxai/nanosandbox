//! gvproxy processes whose supervisor was killed (macOS and Linux). They end with
//! it now; one that an earlier version started, or whose helper process was
//! killed too, is ended by `nanosb gc`.

/// The ones in the process list `ps -ww -eo pid=,ppid=,command=` that are proven to
/// be a sandbox's: the program and its sockets are named as the runtime names them,
/// and nobody owns it any more. Podman's machine has a gvproxy too.
pub fn in_list(ps: &str) -> Vec<i32> {
    let rows: Vec<(i32, i32, &str)> = ps.lines().filter_map(row).collect();
    let adopted = |parent: i32| {
        // Linux gives an orphan to the user's systemd.
        let init = |command: &str| {
            let program = command.split_whitespace().next().unwrap_or_default();
            matches!(
                program.rsplit('/').next(),
                Some("systemd" | "launchd" | "init")
            )
        };
        parent == 1 || rows.iter().any(|(pid, _, c)| *pid == parent && init(c))
    };
    rows.iter()
        .filter(|(_, parent, command)| is_ours(command) && adopted(*parent))
        .map(|(pid, ..)| *pid)
        .collect()
}

fn row(line: &str) -> Option<(i32, i32, &str)> {
    let (pid, rest) = line.trim_start().split_once(char::is_whitespace)?;
    let (parent, command) = rest.trim_start().split_once(char::is_whitespace)?;
    Some((pid.parse().ok()?, parent.parse().ok()?, command.trim()))
}

/// `<path>/gvproxy --listen-vfkit unixgram:///tmp/nanosb-<id>/vfkit.sock -listen
/// unix:///tmp/nanosb-<id>/control.sock …`, with one id, a UUID. Up to v0.4.0 it was
/// `nanosb-<id>-vfkit.sock` and `nanosb-<id>-control.sock`.
fn is_ours(command: &str) -> bool {
    let id = || {
        let (program, args) = command.split_once(" --listen-vfkit unixgram:///tmp/nanosb-")?;
        let (before, rest) = args.split_once("vfkit.sock ")?;
        let id = before.strip_suffix(['/', '-'])?;
        let control = format!("-listen unix:///tmp/nanosb-{before}control.sock");
        (program.ends_with("/gvproxy") && rest.starts_with(&control)).then_some(id)
    };
    let uuid = |id: &str| {
        let parts: Vec<&str> = id.split('-').collect();
        parts.iter().map(|p| p.len()).eq([8, 4, 4, 4, 12])
            && parts.concat().bytes().all(|b| b.is_ascii_hexdigit())
    };
    id().is_some_and(uuid)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_sandboxs_gvproxy_without_an_owner_is_a_left_one() {
        const ID: &str = "5e3ab8d0-6c51-4a0e-9a57-0d2f1c3b4a59";
        let ours = |id: &str, control: &str| {
            format!("/My Home/bin/gvproxy --listen-vfkit unixgram:///tmp/nanosb-{id}/vfkit.sock -listen unix:///tmp/nanosb-{control}/control.sock -ssh-port -1 --notification unix:///tmp/nanosb-{id}/notify.sock")
        };
        let list = [
            "    1     0 /sbin/launchd".to_string(),
            format!("  100     1 {}", ours(ID, ID)),
            // Of v0.4.0.
            format!(
                "  101     1 {}",
                ours(ID, ID).replace("/vfkit.", "-vfkit.").replace("/control.", "-control.")
            ),
            // Its supervisor runs.
            "  200     1 /h/bin/nanosb __supervise web {}".to_string(),
            format!("  201   200 {}", ours(ID, ID)),
            // Linux.
            "  300     1 /usr/lib/systemd/systemd --user".to_string(),
            format!("  301   300 {}", ours(ID, ID)),
            // Another program's, or only named so.
            "  400     1 /opt/podman/bin/gvproxy -mtu 1500 -ssh-port 5 -listen-vfkit unixgram:///tmp/podman/a.sock".to_string(),
            format!("  401     1 {}", ours("web", "web")),
            format!("  402     1 {}", ours(ID, "web")),
            format!("  403     1 vi {}", ID),
            "  404     1 grep gvproxy".to_string(),
            "garbage".to_string(),
        ];
        assert_eq!(in_list(&list.join("\n")), [100, 101, 301]);
    }
}
