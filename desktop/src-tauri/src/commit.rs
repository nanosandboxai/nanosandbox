//! Commit from the editor drawer (design
//! `docs/superpowers/specs/2026-12-23-outputs-changes-editor-design.md`,
//! decision 4): the ticked files of a repository the app cloned, as they are
//! in the working tree, with the user's own git name.

use serde::Serialize;
use ts_rs::TS;

use crate::error::{ApiError, ApiErrorCode};
use crate::repos::{BranchTarget, Of};

/// A commit made.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct Committed {
    /// Its id.
    pub commit: String,
}

/// What the editor's commit bar offers for a repository the app cloned.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct CommitBar {
    /// The files with changes that are not committed (`git status`), the first
    /// [`crate::branch_changes::MAX_LIST`].
    pub files: Vec<CommitFile>,
    /// Why Commit is off whatever is ticked (a merge under way).
    pub off: Option<String>,
}

/// Whose a commit is when the user's git config names nobody: the app's own
/// commits' name (`sandbox::project`'s snapshot commit).
pub const STAND_IN: (&str, &str) = ("nanosandbox", "nanosb@local");

/// A file of the commit bar.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct CommitFile {
    pub path: String,
    /// A staged rename: where it was. Committing `path` commits this too
    /// (its removal), so a rename never becomes a copy.
    pub from: Option<String>,
}

/// What a commit of a repository the sandbox works in directly says.
pub const OWN_REPO: &str = "Commits in your own repository are made by the agent.";
/// What a commit of files with nothing new says.
pub const NOTHING: &str = "Nothing to commit in the ticked files.";
/// What a commit with no message says.
pub const NO_MESSAGE: &str = "Write a commit message.";
/// What a commit with no file says.
pub const NO_FILES: &str = "Tick the files to commit.";

fn invalid(message: impl Into<String>) -> ApiError {
    ApiError::new(ApiErrorCode::InvalidInput, message)
}

/// `why` (as the clone worker says it) as a sentence.
fn sentence(why: &str) -> String {
    let mut c = why.chars();
    let first = c.next().map(|f| f.to_uppercase().collect::<String>());
    let out = first.unwrap_or_default() + c.as_str();
    match out.ends_with('.') {
        true => out,
        false => out + ".",
    }
}

/// Commit `paths` of `t` (relative to its repository) as they are in its
/// working tree, with `message`, by the user's own git name
/// ([`crate::pull_request::identity_or`], else [`STAND_IN`]). Only a repository the app cloned; the
/// index the agent uses is changed only for those paths (they are committed).
pub fn commit_in(t: &BranchTarget, paths: &[String], message: &str) -> Result<Committed, ApiError> {
    let who = match &t.of {
        Of::Clone { source, .. } => crate::pull_request::identity_or(source, STAND_IN, None),
        Of::Folder(_) => (String::new(), String::new()),
    };
    commit_as(t, paths, message, &who)
}

/// [`commit_in`] by `who` (name, e-mail). A ticked path a staged rename moved
/// to brings the path it moved from: the commit has the rename, not a copy.
pub fn commit_as(
    t: &BranchTarget,
    paths: &[String],
    message: &str,
    who: &(String, String),
) -> Result<Committed, ApiError> {
    if message.trim().is_empty() {
        return Err(invalid(NO_MESSAGE));
    }
    if paths.is_empty() {
        return Err(invalid(NO_FILES));
    }
    for p in paths {
        crate::edit_file::checked(p)
            .map_err(|_| invalid(format!("{p} is not a file of the repository.")))?;
    }
    let Of::Clone { source, branch, .. } = &t.of else {
        return Err(invalid(OWN_REPO));
    };
    let moved = crate::branch_changes::renames(&t.place)?;
    let mut all: Vec<&str> = Vec::new();
    for p in paths {
        all.push(p);
        if let Some(from) = moved.get(p) {
            all.push(from);
        }
    }
    all.sort_unstable();
    all.dedup();
    let bytes: Vec<Vec<u8>> = all.iter().map(|p| p.as_bytes().to_vec()).collect();
    let done = sandbox::project::commit_files(
        source,
        &t.place.tree,
        branch,
        &bytes,
        (message.trim_end(), &who.0, &who.1),
    )
    .map_err(|e| ApiError::new(ApiErrorCode::Conflict, sentence(&e)))?;
    // The panel's row and the bar's list are read again now.
    sandbox::looks::no_wait(&t.place.tree);
    match done {
        Some(commit) => Ok(Committed { commit }),
        None => Err(invalid(NOTHING)),
    }
}

/// The commit bar of `t`, a repository the app cloned (else `None`):
/// `uncommitted` are the paths `git status` lists.
pub fn bar_of(t: &BranchTarget, uncommitted: Vec<CommitFile>) -> Option<CommitBar> {
    let Of::Clone { branch, .. } = &t.of else {
        return None;
    };
    let off = match crate::commands::workspace::open_clone(&t.place) {
        Err(e) => Some(e.message),
        Ok(git) => match (git.branch(), git.in_the_middle_of()) {
            (_, Some(what)) => Some(format!(
                "The repository is in the middle of {what}. Finish it first."
            )),
            (on, None) if on != Some(branch.as_str()) => Some(format!(
                "The clone is on {} instead of {branch}.",
                on.unwrap_or("a detached HEAD")
            )),
            _ => None,
        },
    };
    let mut files = uncommitted;
    files.truncate(crate::branch_changes::MAX_LIST);
    Some(CommitBar { files, off })
}

#[cfg(test)]
#[path = "commit_tests.rs"]
mod tests;
