//! The history of one file (the editor drawer's *History*): the last commits
//! that touched it, and what one of them did to it.
//!
//! Read with the rules of the file view: a clone through the host's view of
//! it, the path always literal. A commit is shown only when it is part of the
//! history that was listed.

use nanosb_host::gitcmd::At;
use serde::Serialize;
use ts_rs::TS;

use crate::branch_changes::git_out;
use crate::error::{ApiError, ApiErrorCode};
use crate::file_view::{self, FileContent};

/// How many commits are listed.
pub const MAX_COMMITS: usize = 50;

/// One commit that touched the file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct FileCommit {
    pub id: String,
    /// The first line of its message.
    pub title: String,
    pub author: String,
    /// When it was made, Unix epoch milliseconds.
    #[ts(type = "number")]
    pub at_ms: i64,
}

/// The commits that touched a file, newest first.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct FileHistory {
    pub commits: Vec<FileCommit>,
    /// There are more than [`MAX_COMMITS`]: only the newest are listed.
    pub more: bool,
}

/// Its fields on a line of `git log`: id, time, author, title.
const FORMAT: &str = "--format=%H%x1f%at%x1f%an%x1f%s";

/// The last commits up to `rev` that touched `path`.
pub fn list(at: At<'_>, rev: &str, path: &str) -> Result<FileHistory, ApiError> {
    // A repository with no commit yet has no history (`git log` fails there).
    if commit_id(at, rev).is_none() {
        return Ok(FileHistory {
            commits: Vec::new(),
            more: false,
        });
    }
    let max = format!("--max-count={}", MAX_COMMITS + 1);
    let out = git_out(
        at,
        &[
            "log",
            "--no-color",
            "--no-show-signature",
            "--encoding=UTF-8",
            &max,
            FORMAT,
            rev,
            "--",
            path,
        ],
    )
    .ok_or_else(|| ApiError::internal(format!("the history of {path} could not be read")))?;
    let mut commits: Vec<FileCommit> = out.lines().filter_map(parse).collect();
    let more = commits.len() > MAX_COMMITS;
    commits.truncate(MAX_COMMITS);
    Ok(FileHistory { commits, more })
}

fn parse(line: &str) -> Option<FileCommit> {
    let mut parts = line.splitn(4, '\u{1f}');
    let id = parts.next()?.to_string();
    let seconds: i64 = parts.next()?.parse().ok()?;
    Some(FileCommit {
        id,
        at_ms: seconds.saturating_mul(1000),
        author: parts.next()?.to_string(),
        title: parts.next()?.to_string(),
    })
}

/// What the commit `id` of the history up to `rev` did to `path` (a merge:
/// against its first parent; the first commit: all of it added).
pub fn change(at: At<'_>, rev: &str, id: &str, path: &str) -> Result<FileContent, ApiError> {
    // Only a whole id: never an option or an expression.
    let whole = matches!(id.len(), 40 | 64) && id.bytes().all(|b| b.is_ascii_hexdigit());
    if !whole || git_out(at, &["merge-base", "--is-ancestor", id, rev]).is_none() {
        return Err(ApiError::new(
            ApiErrorCode::NotFound,
            "that commit is not in the file's history",
        ));
    }
    let parent =
        commit_id(at, &format!("{id}^1")).unwrap_or_else(|| empty_tree(id.len()).to_string());
    file_view::git_diff(at, &format!("{parent}..{id}"), path, false)
}

fn commit_id(at: At<'_>, rev: &str) -> Option<String> {
    let rev = format!("{rev}^{{commit}}");
    git_out(at, &["rev-parse", "--verify", "-q", &rev])
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

/// git's id of a tree with nothing in it, for ids of `len` digits.
fn empty_tree(len: usize) -> &'static str {
    if len == 64 {
        "6ef19b41225c5369f1c104d45d8d85efa9b057b53b14b4b9b939dd74decc5321"
    } else {
        "4b825dc642cb6eb9a060e54bf8d69288fbee4904"
    }
}

#[cfg(test)]
#[path = "file_history_tests.rs"]
mod tests;
