//! The workload user of a disk-image root (`exec-agent boot --user`).
//!
//! On a Unix host the runtime resolves the spec's `user` against the guest
//! rootfs on the host and creates a missing named user there (pure agent
//! images ship no `developer`). A Windows host boots an ext4 image it cannot
//! edit in place, so `exec-agent boot` does the same inside the guest, on the
//! sandbox's own writable layer, with the same rules:
//!
//! - `name` or `uid`, optionally `:group` / `:gid`;
//! - a named user missing from `/etc/passwd` is created with a home of
//!   `/home/<name>` and a group of the same name, plus a locked shadow entry
//!   when the image has `/etc/shadow` (else PAM refuses even root's `su`);
//! - a numeric user need not exist; its gid defaults to the uid.
//!
//! The ids of a created user are the first free ones from 1000 up (a Unix
//! host uses its own uid/gid, which has no meaning for a Windows host).

/// What to do for a user spec.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Resolved {
    /// The user's name, when the spec named one.
    pub name: Option<String>,
    pub uid: u32,
    pub gid: u32,
    /// The home directory: the override, else the passwd entry's.
    pub home: Option<String>,
    /// Lines to append to `/etc/passwd`, `/etc/group` and `/etc/shadow`
    /// when the user has to be created.
    pub create: Option<NewUser>,
}

/// Account entries for a user the image does not ship.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewUser {
    pub passwd: String,
    pub group: String,
    pub shadow: String,
}

fn field(line: &str, n: usize) -> Option<&str> {
    line.split(':').nth(n)
}

fn numeric(s: &str) -> Option<u32> {
    (!s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()))
        .then(|| s.parse().ok())
        .flatten()
}

/// The gid of group `name` in `group` (the contents of `/etc/group`).
pub fn group_gid(group: &str, name: &str) -> Option<u32> {
    group
        .lines()
        .find(|l| field(l, 0) == Some(name))
        .and_then(|l| field(l, 2))
        .and_then(numeric)
}

/// The first id from 1000 up that column `col` of `db` does not use.
fn free_id(db: &str, col: usize) -> u32 {
    let used: std::collections::BTreeSet<u32> = db
        .lines()
        .filter_map(|l| field(l, col).and_then(numeric))
        .collect();
    (1000..).find(|id| !used.contains(id)).unwrap_or(1000)
}

/// Resolve `spec` against the guest's `passwd` and `group` files.
pub fn resolve(
    spec: &str,
    home_override: Option<&str>,
    passwd: &str,
    group: &str,
) -> Result<Resolved, String> {
    resolve_with_ids(spec, home_override, passwd, group, None)
}

/// [`resolve`], creating a missing named user with `ids` (`uid`, `gid`): a
/// macOS or Linux host passes its own ids, so the user owns what it writes
/// into host shares (as the host-side user creation of a directory root
/// does).
pub fn resolve_with_ids(
    spec: &str,
    home_override: Option<&str>,
    passwd: &str,
    group: &str,
    ids: Option<(u32, u32)>,
) -> Result<Resolved, String> {
    let spec = spec.trim();
    let (user, group_part) = match spec.split_once(':') {
        Some((u, g)) => (u, Some(g)),
        None => (spec, None),
    };
    if user.is_empty() {
        return Err(format!("invalid user spec '{spec}'"));
    }
    let home_override = home_override.filter(|h| !h.is_empty());
    let entry = match numeric(user) {
        Some(uid) => passwd
            .lines()
            .find(|l| field(l, 2).and_then(numeric) == Some(uid)),
        None => passwd.lines().find(|l| field(l, 0) == Some(user)),
    };
    if let Some(e) = entry {
        if e.split(':').count() < 6 {
            return Err(format!("malformed passwd entry for '{user}'"));
        }
    }
    let explicit_gid = match group_part.filter(|g| !g.is_empty()) {
        Some(g) => Some(match numeric(g) {
            Some(gid) => gid,
            None => group_gid(group, g)
                .ok_or_else(|| format!("group '{g}' not found in guest /etc/group"))?,
        }),
        None => None,
    };
    match (entry, numeric(user)) {
        (Some(e), _) => {
            let uid = field(e, 2)
                .and_then(numeric)
                .ok_or_else(|| format!("malformed passwd entry for '{user}'"))?;
            let gid = explicit_gid
                .or_else(|| field(e, 3).and_then(numeric))
                .unwrap_or(uid);
            let home = home_override
                .map(str::to_string)
                .or_else(|| field(e, 5).filter(|h| !h.is_empty()).map(str::to_string));
            Ok(Resolved {
                name: field(e, 0).map(str::to_string),
                uid,
                gid,
                home,
                create: None,
            })
        }
        (None, Some(uid)) => Ok(Resolved {
            name: None,
            uid,
            gid: explicit_gid.unwrap_or(uid),
            home: home_override.map(str::to_string),
            create: None,
        }),
        (None, None) => {
            if user.contains(['/', ' ', '\n']) {
                return Err(format!("invalid user name '{user}'"));
            }
            // Host ids are used as they are, as the directory root does: the
            // uid decides access to the host's shares.
            let uid = ids.map_or_else(|| free_id(passwd, 2), |(u, _)| u);
            // The user's own group, unless the spec names one.
            let own_gid = group_gid(group, user);
            let wanted_gid = ids.map(|(_, g)| g);
            let gid = explicit_gid.or(own_gid).or(wanted_gid).unwrap_or_else(|| {
                let g = free_id(group, 2);
                if g == uid || group_gid_used(group, uid) {
                    g
                } else {
                    uid
                }
            });
            let home = format!("/home/{user}");
            let group_line = if explicit_gid.is_none() && own_gid.is_none() {
                format!("{user}:x:{gid}:\n")
            } else {
                String::new()
            };
            Ok(Resolved {
                name: Some(user.to_string()),
                uid,
                gid,
                home: Some(home_override.map(str::to_string).unwrap_or(home.clone())),
                create: Some(NewUser {
                    passwd: format!("{user}:x:{uid}:{gid}::{home}:/bin/sh\n"),
                    group: group_line,
                    shadow: format!("{user}:*:19000:0:99999:7:::\n"),
                }),
            })
        }
    }
}

fn group_gid_used(group: &str, gid: u32) -> bool {
    group
        .lines()
        .any(|l| field(l, 2).and_then(numeric) == Some(gid))
}

/// `db` with `line` appended on a line of its own.
pub fn append_line(db: &str, line: &str) -> String {
    let mut out = db.to_string();
    if !out.is_empty() && !out.ends_with('\n') {
        out.push('\n');
    }
    out.push_str(line);
    out
}

/// Whether `spec` means root (or no user at all).
pub fn is_root(spec: Option<&str>) -> bool {
    matches!(
        spec.map(str::trim),
        None | Some("") | Some("0") | Some("0:0") | Some("root") | Some("root:root")
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    const PASSWD: &str = "root:x:0:0:root:/root:/bin/sh\nnode:x:1000:1000::/home/node:/bin/sh\n";
    const GROUP: &str = "root:x:0:\ndialout:x:20:\nnode:x:1000:\ndocker:x:998:\n";

    #[test]
    fn existing_named_user_uses_its_entry() {
        let r = resolve("node", None, PASSWD, GROUP).unwrap();
        assert_eq!((r.uid, r.gid), (1000, 1000));
        assert_eq!(r.home.as_deref(), Some("/home/node"));
        assert_eq!(r.name.as_deref(), Some("node"));
        assert!(r.create.is_none());
        let r = resolve("node:docker", Some("/w"), PASSWD, GROUP).unwrap();
        assert_eq!((r.uid, r.gid), (1000, 998));
        assert_eq!(r.home.as_deref(), Some("/w"));
    }

    #[test]
    fn missing_named_user_is_created_with_free_ids() {
        let r = resolve("developer", Some("/home/developer"), PASSWD, GROUP).unwrap();
        assert_eq!((r.uid, r.gid), (1001, 1001));
        let c = r.create.unwrap();
        assert_eq!(c.passwd, "developer:x:1001:1001::/home/developer:/bin/sh\n");
        assert_eq!(c.group, "developer:x:1001:\n");
        assert!(c.shadow.starts_with("developer:*:"));
        // An empty image: ids start at 1000.
        let r = resolve("developer", None, "", "").unwrap();
        assert_eq!((r.uid, r.gid), (1000, 1000));
        assert_eq!(r.home.as_deref(), Some("/home/developer"));
    }

    #[test]
    fn created_user_takes_a_named_group_or_its_own() {
        let r = resolve("dev:dialout", None, PASSWD, GROUP).unwrap();
        assert_eq!(r.gid, 20);
        assert_eq!(r.create.unwrap().group, "");
        // A free uid whose number is a taken gid gets another gid.
        let group = "root:x:0:\nx:x:1000:\n";
        let r = resolve("dev", None, "root:x:0:0::/root:/bin/sh\n", group).unwrap();
        assert_eq!(r.uid, 1000);
        assert_eq!(r.gid, 1001);
    }

    #[test]
    fn numeric_users() {
        let r = resolve("1000", None, PASSWD, GROUP).unwrap();
        assert_eq!(r.name.as_deref(), Some("node"));
        let r = resolve("2000", Some("/h"), PASSWD, GROUP).unwrap();
        assert_eq!((r.uid, r.gid, r.name), (2000, 2000, None));
        assert_eq!(r.home.as_deref(), Some("/h"));
        assert!(r.create.is_none());
        assert_eq!(resolve("2000:20", None, PASSWD, GROUP).unwrap().gid, 20);
    }

    #[test]
    fn bad_specs_are_errors() {
        assert!(resolve("", None, PASSWD, GROUP).is_err());
        assert!(resolve(":20", None, PASSWD, GROUP).is_err());
        assert!(resolve("node:nogroup", None, PASSWD, GROUP).is_err());
        assert!(resolve("a/b", None, PASSWD, GROUP).is_err());
        assert!(resolve("bad", None, "bad:x:1\n", GROUP).is_err());
    }

    #[test]
    fn root_specs() {
        for s in [None, Some(""), Some("0"), Some("root"), Some("0:0")] {
            assert!(is_root(s), "{s:?}");
        }
        assert!(!is_root(Some("developer")));
        assert!(!is_root(Some("1000")));
    }

    #[test]
    fn append_keeps_lines_separate() {
        assert_eq!(append_line("a", "b\n"), "a\nb\n");
        assert_eq!(append_line("a\n", "b\n"), "a\nb\n");
        assert_eq!(append_line("", "b\n"), "b\n");
    }

    #[test]
    fn created_user_takes_the_host_ids() {
        let r = resolve_with_ids("developer", None, PASSWD, GROUP, Some((501, 20))).unwrap();
        assert_eq!((r.uid, r.gid), (501, 20));
        let new = r.create.unwrap();
        assert!(
            new.passwd.starts_with("developer:x:501:20:"),
            "{}",
            new.passwd
        );
        assert_eq!(new.group, "developer:x:20:\n");
        // An existing user keeps its ids.
        let r = resolve_with_ids("node", None, PASSWD, GROUP, Some((501, 20))).unwrap();
        assert_eq!((r.uid, r.gid), (1000, 1000));
        assert!(r.create.is_none());
    }
}
