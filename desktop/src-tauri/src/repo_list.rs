//! The user's own repositories on GitHub, to pick one in *Add project*: what
//! `gh` lists with the sign-in it has on this computer. The app has no
//! sign-in of its own; without `gh`, the address is typed.

use std::path::Path;
use std::time::Duration;

use nanosb_platform::limited::{self, Limits};
use serde::Serialize;
use ts_rs::TS;

use crate::error::{ApiError, ApiErrorCode};
use crate::tools;

/// How many are asked for at once, and how often: the last pushed ones.
const PAGE: usize = 100;
const PAGES: usize = 5;

/// A repository the user can pick.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct RepoChoice {
    /// `owner/repository`.
    pub name: String,
    /// What it is copied from: https or ssh, as `gh` is set up.
    pub address: String,
    pub private: bool,
}

/// The repositories the account of `gh` can read, the last pushed first;
/// `None` when it is not signed in.
pub fn list(gh: &Path) -> Result<Option<Vec<RepoChoice>>, ApiError> {
    if ask(gh, &["auth", "token", "--hostname", "github.com"])?.is_err() {
        return Ok(None);
    }
    let protocol = ask(gh, &["config", "get", "git_protocol", "-h", "github.com"])?;
    let ssh = protocol.is_ok_and(|p| p.trim() == "ssh");
    let mut all = Vec::new();
    for page in 1..=PAGES {
        let path = format!("user/repos?sort=pushed&per_page={PAGE}&page={page}");
        let out = ask(
            gh,
            &[
                "api",
                "--hostname",
                "github.com",
                &path,
                "--jq",
                ".[] | [.full_name, .clone_url, .ssh_url, .private] | @tsv",
            ],
        )?
        .map_err(|why| {
            ApiError::new(
                ApiErrorCode::Conflict,
                format!("GitHub did not list your repositories: {why}"),
            )
        })?;
        let found = parse(&out, ssh);
        let last = found.len() < PAGE;
        all.extend(found);
        if last {
            break;
        }
    }
    Ok(Some(all))
}

fn parse(out: &str, ssh: bool) -> Vec<RepoChoice> {
    out.lines()
        .filter_map(|line| {
            let mut parts = line.split('\t');
            let (name, https, by_ssh) = (parts.next()?, parts.next()?, parts.next()?);
            Some(RepoChoice {
                name: name.to_string(),
                address: if ssh { by_ssh } else { https }.to_string(),
                private: parts.next()? == "true",
            })
        })
        .collect()
}

/// What `gh` printed, or (`Err` inside) why it failed. Its token is never kept.
fn ask(gh: &Path, args: &[&str]) -> Result<Result<String, String>, ApiError> {
    let mut cmd = tools::command(gh);
    cmd.args(args)
        .env("GH_PROMPT_DISABLED", "1")
        .env("GH_NO_UPDATE_NOTIFIER", "1");
    let time = Duration::from_secs(20);
    let limits = Limits {
        time,
        idle: time,
        memory: 1 << 30,
        output: 4 << 20,
        cut_output: false,
    };
    let done = limited::run(cmd, Vec::new(), limits)
        .map_err(|e| ApiError::internal(format!("gh: {e}")))?;
    Ok(if done.status.success() {
        Ok(String::from_utf8_lossy(&done.stdout).into_owned())
    } else {
        Err(String::from_utf8_lossy(&done.stderr).trim().to_string())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_address_is_the_kind_gh_uses() {
        let out = "acme/shop\thttps://github.com/acme/shop.git\tgit@github.com:acme/shop.git\ttrue\nbroken\n";
        let shop = |address: &str| RepoChoice {
            name: "acme/shop".to_string(),
            address: address.to_string(),
            private: true,
        };
        assert_eq!(
            parse(out, false),
            [shop("https://github.com/acme/shop.git")]
        );
        assert_eq!(parse(out, true), [shop("git@github.com:acme/shop.git")]);
    }

    /// A `gh` that answers as `body` says.
    #[cfg(unix)]
    fn gh(dir: &Path, body: &str) -> std::path::PathBuf {
        use std::os::unix::fs::PermissionsExt;
        let path = dir.join("gh");
        std::fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        path
    }

    #[cfg(unix)]
    #[test]
    fn gh_lists_them_only_when_it_is_signed_in() {
        let tmp = tempfile::tempdir().unwrap();
        let out = gh(tmp.path(), "exit 1");
        assert_eq!(list(&out).unwrap(), None);
        let signed = gh(
            tmp.path(),
            r#"case "$1" in
auth) echo secret ;;
config) echo https ;;
api) printf 'acme/shop\thttps://github.com/acme/shop.git\tgit@github.com:acme/shop.git\tfalse\n' ;;
esac"#,
        );
        let got = list(&signed).unwrap().unwrap();
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].name, "acme/shop");
        assert!(!got[0].private);
        let fails = gh(
            tmp.path(),
            r#"[ "$1" = api ] && { echo "HTTP 403" >&2; exit 1; }; exit 0"#,
        );
        assert!(list(&fails).unwrap_err().message.contains("HTTP 403"));
    }
}
