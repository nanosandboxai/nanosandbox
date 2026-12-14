//! Isolated workspace seeding at boot (`NANOSB_WORKSPACE`, used by Windows
//! hosts).
//!
//! The host bundles the project repository (`git bundle`) into a directory
//! it shares with the guest. Before the workload starts, this clones the
//! bundle onto the guest's own disk at the workspace target and checks out
//! the sandbox branch. On a later boot of the same sandbox the clone is
//! already there: only the host's refs are refreshed (`refs/remotes/host/*`),
//! so the guest's own work is never overwritten.
//!
//! After boot the host moves changes with the same tools over the exec
//! channel: it runs `git bundle create` / `git fetch` in the guest and its
//! own `git` on the host side.

use serde::Deserialize;

/// The boot-time workspace plan the host sends as `NANOSB_WORKSPACE`.
#[derive(Debug, Clone, Deserialize, PartialEq)]
pub struct WorkspacePlan {
    /// Guest path of the host's bundle.
    pub bundle: String,
    /// Guest directory that holds the clone.
    pub target: String,
    /// Branch the sandbox works on.
    pub branch: String,
}

/// `git` with the guest-side defaults: no ownership check (the agent runs
/// as root over directories the image may give to another user).
pub fn git(dir: Option<&str>, args: &[&str]) -> Vec<String> {
    let mut v = vec!["git".to_string(), "-c".into(), "safe.directory=*".into()];
    if let Some(d) = dir {
        v.push("-C".into());
        v.push(d.into());
    }
    v.extend(args.iter().map(|a| a.to_string()));
    v
}

/// Fetch the host's branches and tags from the bundle.
pub fn fetch_host(plan: &WorkspacePlan) -> Vec<String> {
    git(
        Some(&plan.target),
        &[
            "fetch",
            "-q",
            "--force",
            &plan.bundle,
            "+refs/heads/*:refs/remotes/host/*",
            "+refs/tags/*:refs/tags/*",
            "+HEAD:refs/remotes/host/HEAD",
        ],
    )
}

/// The checkout of the sandbox branch on first boot: the host's branch of
/// that name when it has one, else the host's `HEAD`.
pub fn checkout(plan: &WorkspacePlan, host_has_branch: bool) -> Vec<String> {
    let start = if host_has_branch {
        format!("refs/remotes/host/{}", plan.branch)
    } else {
        "refs/remotes/host/HEAD".to_string()
    };
    git(
        Some(&plan.target),
        &["checkout", "-q", "-f", "-B", &plan.branch, &start],
    )
}

/// Run `argv`, failing with its stderr.
#[cfg(target_os = "linux")]
fn run(argv: &[String]) -> Result<std::process::Output, String> {
    let out = std::process::Command::new(&argv[0])
        .args(&argv[1..])
        .stdin(std::process::Stdio::null())
        .output()
        .map_err(|e| {
            format!(
                "{}: {e} (the isolated workspace needs git in the image)",
                argv[0]
            )
        })?;
    if !out.status.success() {
        return Err(format!(
            "{} failed: {}",
            argv[1..].join(" "),
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    Ok(out)
}

/// Give root-owned entries under `root` (not following symlinks, not
/// entering directories mounted from another file system) to `owner`
/// (`uid`, `gid`). Only directories are compared by device: on the guest's
/// overlay root a regular file reports the device of the layer it lives on,
/// not the overlay's.
#[cfg(target_os = "linux")]
fn give_tree(root: &std::path::Path, owner: (u32, u32)) -> std::io::Result<()> {
    use std::os::unix::fs::MetadataExt;
    let dev = std::fs::symlink_metadata(root)?.dev();
    let mut stack = vec![root.to_path_buf()];
    while let Some(p) = stack.pop() {
        let m = std::fs::symlink_metadata(&p)?;
        if m.file_type().is_symlink() || (m.is_dir() && m.dev() != dev) {
            continue;
        }
        if m.uid() == 0 && m.gid() == 0 {
            std::os::unix::fs::lchown(&p, Some(owner.0), Some(owner.1))?;
        }
        if m.is_dir() {
            for e in std::fs::read_dir(&p)? {
                stack.push(e?.path());
            }
        }
    }
    Ok(())
}

/// Seed or refresh the clone described by `NANOSB_WORKSPACE`, if set.
///
/// The clone is made as root; with `owner` (the workload user's `uid`,
/// `gid`) what it created is then given to that user, so the agent can
/// edit the checkout and commit (`.git` included). On a refresh only `.git`
/// is walked: the fetch writes nothing else.
#[cfg(target_os = "linux")]
pub fn seed_from_env(owner: Option<(u32, u32)>) -> Result<(), String> {
    let Ok(raw) = std::env::var("NANOSB_WORKSPACE") else {
        return Ok(());
    };
    let plan: WorkspacePlan =
        serde_json::from_str(&raw).map_err(|e| format!("bad NANOSB_WORKSPACE: {e}"))?;
    let fresh = !std::path::Path::new(&plan.target).join(".git").exists();
    if fresh {
        std::fs::create_dir_all(&plan.target)
            .map_err(|e| format!("create {}: {e}", plan.target))?;
        run(&git(Some(&plan.target), &["init", "-q"]))?;
        // As the Unix host does for its clones: git skips the agent-state
        // directories in the workspace home.
        let info = std::path::Path::new(&plan.target).join(".git/info");
        std::fs::create_dir_all(&info)
            .and_then(|()| {
                let exclude = info.join("exclude");
                let mut body = std::fs::read_to_string(&exclude).unwrap_or_default();
                if !body.is_empty() && !body.ends_with('\n') {
                    body.push('\n');
                }
                body.push_str(runtime_config::AGENT_STATE_EXCLUDES);
                std::fs::write(&exclude, body)
            })
            .map_err(|e| format!("write {}/exclude: {e}", info.display()))?;
    }
    run(&fetch_host(&plan))?;
    if fresh {
        let host_branch = format!("refs/remotes/host/{}", plan.branch);
        let has = run(&git(
            Some(&plan.target),
            &["rev-parse", "-q", "--verify", &host_branch],
        ))
        .is_ok();
        run(&checkout(&plan, has))?;
    }
    if let Some(owner) = owner {
        let target = std::path::Path::new(&plan.target);
        let root = if fresh {
            target.to_path_buf()
        } else {
            target.join(".git")
        };
        give_tree(&root, owner)
            .map_err(|e| format!("give {} to uid {}: {e}", root.display(), owner.0))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plan() -> WorkspacePlan {
        serde_json::from_str(
            r#"{"bundle":"/.nanosb/ws/seed.bundle","target":"/work","branch":"nanosb/abc"}"#,
        )
        .unwrap()
    }

    #[test]
    fn fetch_maps_host_branches_to_remote_refs() {
        let v = fetch_host(&plan());
        assert_eq!(&v[..5], ["git", "-c", "safe.directory=*", "-C", "/work"]);
        assert!(v.contains(&"/.nanosb/ws/seed.bundle".to_string()));
        assert!(v.contains(&"+refs/heads/*:refs/remotes/host/*".to_string()));
        assert!(v.contains(&"+HEAD:refs/remotes/host/HEAD".to_string()));
    }

    #[test]
    fn checkout_starts_from_the_host_branch_or_head() {
        assert_eq!(
            checkout(&plan(), true).last().unwrap(),
            "refs/remotes/host/nanosb/abc"
        );
        let v = checkout(&plan(), false);
        assert_eq!(v.last().unwrap(), "refs/remotes/host/HEAD");
        assert!(v.contains(&"-B".to_string()) && v.contains(&"nanosb/abc".to_string()));
    }

    /// Seed a clone from a real bundle and refresh it (needs git).
    #[cfg(target_os = "linux")]
    #[test]
    fn seeds_and_refreshes_a_clone() {
        let tmp = std::env::temp_dir().join(format!("ws-seed-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        let src = tmp.join("src");
        std::fs::create_dir_all(&src).unwrap();
        let s = src.to_str().unwrap();
        let ident = ["-c", "user.name=t", "-c", "user.email=t@t"];
        run(&git(Some(s), &["init", "-q"])).unwrap();
        std::fs::write(src.join("a.txt"), "one\n").unwrap();
        run(&git(Some(s), &["add", "-A"])).unwrap();
        let mut c = ident.to_vec();
        c.extend(["commit", "-q", "-m", "one"]);
        run(&git(Some(s), &c)).unwrap();
        let bundle = tmp.join("seed.bundle");
        let b = bundle.to_str().unwrap();
        run(&git(
            Some(s),
            &["bundle", "create", b, "HEAD", "--branches", "--tags"],
        ))
        .unwrap();

        let target = tmp.join("work");
        let p = WorkspacePlan {
            bundle: b.into(),
            target: target.to_str().unwrap().into(),
            branch: "nanosb/t".into(),
        };
        std::env::set_var(
            "NANOSB_WORKSPACE",
            serde_json::json!({
                "bundle": p.bundle, "target": p.target, "branch": p.branch
            })
            .to_string(),
        );
        seed_from_env(None).unwrap();
        assert_eq!(
            std::fs::read_to_string(target.join("a.txt")).unwrap(),
            "one\n"
        );
        let exclude = std::fs::read_to_string(target.join(".git/info/exclude")).unwrap();
        assert!(exclude.contains(".nanosandbox/"), "{exclude}");
        let head = run(&git(Some(&p.target), &["symbolic-ref", "HEAD"])).unwrap();
        assert_eq!(
            String::from_utf8_lossy(&head.stdout).trim(),
            "refs/heads/nanosb/t"
        );

        // A guest edit survives a refresh with new host commits.
        std::fs::write(target.join("a.txt"), "guest\n").unwrap();
        std::fs::write(src.join("b.txt"), "two\n").unwrap();
        run(&git(Some(s), &["add", "-A"])).unwrap();
        let mut c = ident.to_vec();
        c.extend(["commit", "-q", "-m", "two"]);
        run(&git(Some(s), &c)).unwrap();
        run(&git(
            Some(s),
            &["bundle", "create", b, "HEAD", "--branches", "--tags"],
        ))
        .unwrap();
        seed_from_env(None).unwrap();
        std::env::remove_var("NANOSB_WORKSPACE");
        assert_eq!(
            std::fs::read_to_string(target.join("a.txt")).unwrap(),
            "guest\n"
        );
        let log = run(&git(
            Some(&p.target),
            &["log", "--format=%s", "refs/remotes/host/HEAD"],
        ))
        .unwrap();
        assert_eq!(String::from_utf8_lossy(&log.stdout), "two\none\n");
        let _ = std::fs::remove_dir_all(&tmp);
    }
}
