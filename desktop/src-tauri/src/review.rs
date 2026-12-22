//! What a push of a branch holds.
//!
//! The panel compares files on disk; a push sends commits, and those may hold
//! more: a file that is ignored now, one that a later commit removes again. So
//! what Create PR shows is read from the copy that was taken over to the app's
//! repository ([`BranchTarget::take_over`]), named by its commit, and only that
//! commit is pushed ([`Agreed`]).

use nanosb_host::gitcmd::{At, UserRepo};
use sandbox::folder_repo::{Agreed, Taken};
use serde::Serialize;
use ts_rs::TS;

use crate::branch_changes as bc;
use crate::commands::workspace::ChangedFile;
use crate::error::{ApiError, ApiErrorCode};

/// The most commits, files and uncommitted files that are listed; the counts
/// are of all.
pub const MAX: usize = 500;

/// A commit of the branch.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct BranchCommit {
    pub id: String,
    pub subject: String,
}

/// What would be pushed.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct Review {
    /// The commit that is pushed; comes back in the request.
    pub head: String,
    /// Oldest first.
    pub commits: Vec<BranchCommit>,
    pub commit_count: u32,
    /// How many of them were there before the sandbox: the user's own that are
    /// not on the default branch yet.
    pub earlier_commits: u32,
    /// What the commits change, all in all.
    pub files: Vec<ChangedFile>,
    pub file_count: u32,
    /// Files that are only in the history: a commit has them, a later one
    /// removes them or changes them back. They are pushed all the same.
    pub only_in_history: Vec<String>,
    pub only_in_history_count: u32,
    /// The files *Commit … first* would commit.
    pub uncommitted: Vec<String>,
    pub uncommitted_count: u32,
    /// Stands for the whole list of those; comes back in the request.
    pub uncommitted_state: String,
}

fn count(n: usize) -> u32 {
    u32::try_from(n).unwrap_or(u32::MAX)
}

/// What git says of the app's repository; never nothing for something.
fn ask(own: &UserRepo, args: &[&str]) -> Result<String, ApiError> {
    let out = At::Own(own).git().args(args).output();
    let why = match out {
        Ok(out) if out.status.success() => {
            return Ok(String::from_utf8_lossy(&out.stdout).into_owned())
        }
        Ok(out) => String::from_utf8_lossy(&out.stderr).trim().to_string(),
        Err(e) => e.to_string(),
    };
    Err(ApiError::new(
        ApiErrorCode::Conflict,
        format!("What would be pushed can't be read: {why}"),
    ))
}

/// Where the branch at `head` left the history of its start, by what was taken
/// to `own`: the folder's own word for that is not enough.
pub fn base_in(own: &UserRepo, head: &str) -> Result<String, ApiError> {
    let base = ask(own, &["merge-base", sandbox::folder_repo::BASE, head])?;
    Ok(base.trim().to_string())
}

impl Review {
    /// Of what was `taken` to `own`, since `base`. `before`: the commit the user
    /// was at when the sandbox started.
    pub fn of(
        own: &UserRepo,
        taken: Taken,
        base: &str,
        before: Option<&str>,
    ) -> Result<Self, ApiError> {
        let head = &taken.head;
        let range = format!("{base}..{head}");
        let number = |range: &str| -> Result<u32, ApiError> {
            let n = ask(own, &["rev-list", "--count", range])?;
            let n = n.trim().parse();
            n.map_err(|_| ApiError::internal("git counted no commits"))
        };
        let commit_count = number(&range)?;
        let log = ask(own, &["log", "--reverse", "-z", "--format=%H %s", &range])?;
        let commits = log
            .split('\0')
            .filter_map(|l| l.split_once(' '))
            .take(MAX)
            .map(|(id, subject)| BranchCommit {
                id: id.to_string(),
                subject: subject.to_string(),
            })
            .collect();
        // (A commit that was undone since is not in there at all.)
        let known = |id: &&str| ask(own, &["cat-file", "-e", &format!("{id}^{{commit}}")]).is_ok();
        let earlier_commits = match before.filter(known) {
            Some(before) => commit_count.saturating_sub({
                let since = ["rev-list", "--count", head, "--not", base, before];
                ask(own, &since)?.trim().parse().unwrap_or(commit_count)
            }),
            None => 0,
        };
        let mut files = bc::diff_files(At::Own(own), &range)?;
        // Of a merge: what is as in none of its parents.
        let touched = [
            "log",
            "-c",
            "-z",
            "--format=",
            "--name-only",
            "--no-renames",
            &range,
        ];
        let touched = ask(own, &touched)?;
        let listed: std::collections::HashSet<&str> =
            files.iter().map(|f| f.path.as_str()).collect();
        let mut only: Vec<String> = touched
            .split('\0')
            .map(|p| p.trim_start_matches('\n'))
            .filter(|p| !p.is_empty() && !listed.contains(p))
            .map(str::to_string)
            .collect();
        only.sort();
        only.dedup();
        let mut out = Self {
            commit_count,
            commits,
            earlier_commits,
            file_count: count(files.len()),
            only_in_history_count: count(only.len()),
            uncommitted_count: count(taken.uncommitted.len()),
            uncommitted_state: taken.state,
            head: taken.head,
            ..Self::default()
        };
        files.truncate(MAX);
        only.truncate(MAX);
        out.uncommitted = taken.uncommitted;
        out.uncommitted.truncate(MAX);
        (out.files, out.only_in_history) = (files, only);
        Ok(out)
    }

    /// `Err` when the push holds files that `shown`, the panel's list, has not,
    /// or holds them otherwise than they are on disk: the panel shows what is on
    /// disk.
    pub fn is_shown_by(&self, shown: &[ChangedFile]) -> Result<(), ApiError> {
        let changed = |p: &str| {
            self.uncommitted
                .iter()
                .any(|u| u.trim_end_matches('/') == p)
        };
        if let Some(f) = self.files.iter().find(|f| changed(&f.path)) {
            return Err(ApiError::new(
                ApiErrorCode::Conflict,
                format!(
                    "{} is pushed as it was committed, not as the list of changed files shows it. Look at it with Create PR first",
                    f.path
                ),
            ));
        }
        let has = |path: &str| shown.iter().any(|f| f.path == path);
        let mut hidden = self
            .files
            .iter()
            .map(|f| f.path.as_str())
            .chain(self.only_in_history.iter().map(String::as_str))
            .filter(|p| !has(p));
        let all = self.file_count as usize > MAX || self.only_in_history_count as usize > MAX;
        let first = match hidden.next() {
            Some(path) => format!("{path}, which the list of changed files does not show"),
            None if all => "more files than can be listed".to_string(),
            None => return Ok(()),
        };
        Err(ApiError::new(
            ApiErrorCode::Conflict,
            format!("The commits hold {first}. Look at them with Create PR first"),
        ))
    }
}

/// What the user agreed to by the two names from [`Review`].
pub fn agreed(head: &str, state: &str) -> Agreed {
    Agreed {
        head: head.to_string(),
        state: state.to_string(),
    }
}

#[cfg(test)]
#[path = "review_tests.rs"]
mod tests;
