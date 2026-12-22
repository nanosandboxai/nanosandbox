//! A Git repo pane's branch work: everything on the clone's branch against
//! the commit it started from, the panel's branch row and Changes screen.
//!
//! The list is `git diff <base>` of the clone's working tree (commits on
//! the branch and uncommitted work together, `--no-renames`), plus the
//! untracked files (new files the agent has not added), with +/− counts.
//! **Earlier work** is the branches kept from this project's killed
//! sandboxes: Kill fetches each sandbox's work into the project repo as
//! `refs/nanosb/<id>` ([`sandbox::project`]), listed newest first with
//! their changes against where they left the project's branch.
//!
//! Every git command is the hardened `host_git` (the clone is the agent's:
//! no hooks, external diff or textconv drivers, literal pathspecs).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use nanosb_host::gitcmd::{At, CloneGit, UserRepo, NO_SUBMODULES};
use serde::Serialize;
use ts_rs::TS;

use crate::commands::workspace::{parse_numstat_z, read_untracked, ChangedFile, FileDiff};
use crate::error::{ApiError, ApiErrorCode};

/// Past this many files, or [`LARGE_LINES`] changed lines, the screen says
/// "Large diff".
pub const LARGE_FILES: usize = 100;
/// See [`LARGE_FILES`].
pub const LARGE_LINES: u64 = 5_000;
/// The most files the list returns.
pub const MAX_LIST: usize = 500;
/// The most lines a file's diff shows on the Changes screen.
pub const DIFF_LINES: usize = 400;
/// The most earlier branches listed.
pub const MAX_EARLIER: usize = 20;

/// The panel's branch row: the branch, where it started, and its totals.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct BranchSummary {
    /// The project folder's name.
    pub project: String,
    /// The clone's branch (`nanosb/<id>` or the name given at create).
    pub branch: String,
    /// The project repo's branch it started from (its current branch), else
    /// the start commit's short id.
    pub base_name: String,
    /// Commits on the branch since the start.
    pub commits: u32,
    /// Files with uncommitted changes (`git status`).
    pub uncommitted: u32,
    /// Files changed against the start (committed or not, untracked included).
    pub files: u32,
    #[ts(type = "number")]
    pub added: u64,
    #[ts(type = "number")]
    pub removed: u64,
    /// Past [`LARGE_FILES`] files or [`LARGE_LINES`] lines.
    pub large: bool,
}

/// A branch kept from a killed sandbox of the project (`refs/nanosb/<id>`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct EarlierWork {
    /// `refs/nanosb/<id>`.
    pub reference: String,
    /// `nanosb/<id>`, as shown.
    pub name: String,
    /// Its last commit's time (ms since the epoch).
    #[ts(type = "number")]
    pub committed_ms: u64,
    pub files: u32,
    #[ts(type = "number")]
    pub added: u64,
    #[ts(type = "number")]
    pub removed: u64,
}

/// The Changes screen: the summary, the files, and the earlier branches.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct BranchChanges {
    pub summary: BranchSummary,
    pub files: Vec<ChangedFile>,
    /// More than [`MAX_LIST`] files: only the first are listed.
    pub truncated: bool,
    pub earlier: Vec<EarlierWork>,
}

fn git_out(at: At<'_>, args: &[&str]) -> Option<String> {
    let out = at
        .git()
        .env("GIT_LITERAL_PATHSPECS", "1")
        .args(args)
        .output()
        .ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).into_owned())
}

fn conflict(msg: impl Into<String>) -> ApiError {
    ApiError::new(ApiErrorCode::Conflict, msg)
}

/// The project repo's current branch, else `base`'s short id.
pub fn base_name(source: &UserRepo, base: &str) -> String {
    git_out(At::Own(source), &["symbolic-ref", "--short", "-q", "HEAD"])
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| base.chars().take(7).collect())
}

/// `git diff --name-status -z --no-renames` output: path → status letter.
fn parse_name_status_z(out: &str) -> BTreeMap<String, String> {
    let mut map = BTreeMap::new();
    let mut it = out.split('\0');
    while let (Some(status), Some(path)) = (it.next(), it.next()) {
        let status = status.trim_start_matches('\n');
        if status.is_empty() || path.is_empty() {
            continue;
        }
        let letter = match status.chars().next() {
            Some('A') => "A",
            Some('D') => "D",
            _ => "M",
        };
        map.insert(path.to_string(), letter.to_string());
    }
    map
}

/// The diff args shared by every command here.
const DIFF: &[&str] = &[
    "diff",
    "--no-ext-diff",
    "--no-textconv",
    "--no-color",
    "--no-renames",
    NO_SUBMODULES,
];

fn with_diff<'a>(extra: &[&'a str]) -> Vec<&'a str> {
    DIFF.iter().copied().chain(extra.iter().copied()).collect()
}

/// Files changed `at` a repository by `range` (one commit = against the working
/// tree; `a..b` = between commits), with counts.
fn diff_files(at: At<'_>, range: &str) -> Result<Vec<ChangedFile>, ApiError> {
    let names = git_out(at, &with_diff(&["--name-status", "-z", range]))
        .ok_or_else(|| ApiError::internal("git diff failed"))?;
    let counts = git_out(at, &with_diff(&["--numstat", "-z", range]))
        .map(|o| parse_numstat_z(&o))
        .unwrap_or_default();
    Ok(parse_name_status_z(&names)
        .into_iter()
        .map(|(path, status)| {
            let c = counts.get(&path).copied();
            ChangedFile {
                status,
                added: c.map(|c| c.0),
                removed: c.map(|c| c.1),
                path,
            }
        })
        .collect())
}

/// What git says of the clone; why it did not when it failed or was stopped,
/// so that nothing is taken for "no changes".
fn ask(git: &CloneGit, args: &[&str]) -> Result<String, ApiError> {
    let out = At::Clone(git).git().args(args).output();
    let why = match out {
        Ok(out) if out.status.success() => {
            return Ok(String::from_utf8_lossy(&out.stdout).into_owned())
        }
        Ok(out) => String::from_utf8_lossy(&out.stderr).trim().to_string(),
        Err(e) => e.to_string(),
    };
    Err(ApiError::internal(format!(
        "The sandbox's changes could not be read: {why}"
    )))
}

/// Untracked files of the clone (not ignored), each a new file with its line count.
fn untracked(git: &CloneGit) -> Result<Vec<ChangedFile>, ApiError> {
    let clone = git.work_tree();
    let list = ask(git, &["ls-files", "--others", "--exclude-standard", "-z"])?;
    Ok(list
        .split('\0')
        .filter(|p| !p.is_empty())
        .map(|p| {
            let lines = read_untracked(clone, p)
                .map(|t| u32::try_from(t.lines().count()).unwrap_or(u32::MAX));
            ChangedFile {
                status: "A".to_string(),
                path: p.to_string(),
                added: lines,
                removed: lines.map(|_| 0),
            }
        })
        .collect())
}

/// Every file of the clone's branch against `base`: tracked changes
/// (committed or not) and untracked files, sorted by path.
pub fn branch_files(clone: &Path, base: &str) -> Result<Vec<ChangedFile>, ApiError> {
    let git = crate::commands::workspace::open_clone(clone)?;
    let mut files = diff_files(At::Clone(&git), base)?;
    files.extend(untracked(&git)?);
    files.sort_by(|a, b| a.path.cmp(&b.path));
    files.dedup_by(|a, b| a.path == b.path);
    Ok(files)
}

fn totals(files: &[ChangedFile]) -> (u64, u64) {
    files.iter().fold((0, 0), |(a, r), f| {
        (
            a + u64::from(f.added.unwrap_or(0)),
            r + u64::from(f.removed.unwrap_or(0)),
        )
    })
}

fn is_large(files: usize, added: u64, removed: u64) -> bool {
    files > LARGE_FILES || added + removed > LARGE_LINES
}

/// The summary of the clone's branch. `Err` when git can't say what is not
/// committed: Create PR would leave it out.
pub fn summary(
    clone: &Path,
    source: &UserRepo,
    base: &str,
    branch: &str,
    files: &[ChangedFile],
) -> Result<BranchSummary, ApiError> {
    let git = crate::commands::workspace::open_clone(clone)?;
    let commits = ask(&git, &["rev-list", "--count", &format!("{base}..HEAD")])?
        .trim()
        .parse()
        .unwrap_or(0);
    let status = ask(&git, &["status", "--porcelain", "-z", NO_SUBMODULES])?;
    let uncommitted = crate::commands::workspace::parse_porcelain(&status).len();
    let (added, removed) = totals(files);
    Ok(BranchSummary {
        project: source
            .path()
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default(),
        branch: branch.to_string(),
        base_name: base_name(source, base),
        commits,
        uncommitted: u32::try_from(uncommitted).unwrap_or(u32::MAX),
        files: u32::try_from(files.len()).unwrap_or(u32::MAX),
        added,
        removed,
        large: is_large(files.len(), added, removed),
    })
}

/// Where an earlier branch left the project's branch: the merge base of
/// `reference` and `base_name` (the ref's parent when there is none).
fn fork_point(source: &UserRepo, reference: &str, base_name: &str) -> Option<String> {
    git_out(At::Own(source), &["merge-base", base_name, reference])
        .or_else(|| git_out(At::Own(source), &["rev-parse", &format!("{reference}^")]))
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

/// The project's earlier branches (`refs/nanosb/*`, and `refs/nanosb-more/*`
/// for the work a Windows sandbox had beside its branch; newest first, at most
/// [`MAX_EARLIER`]), but `skip` (the pane's own).
pub fn earlier(source: &UserRepo, base_name: &str, skip: Option<&str>) -> Vec<EarlierWork> {
    let Some(list) = git_out(
        At::Own(source),
        &[
            "for-each-ref",
            "--sort=-committerdate",
            "--format=%(refname)%00%(committerdate:unix)",
            "refs/nanosb/",
            "refs/nanosb-more/",
        ],
    ) else {
        return Vec::new();
    };
    list.lines()
        .filter_map(|line| {
            let (reference, when) = line.split_once('\0')?;
            (Some(reference) != skip).then_some((
                reference.to_string(),
                when.trim().parse::<u64>().unwrap_or(0),
            ))
        })
        .take(MAX_EARLIER)
        .map(|(reference, when)| {
            let files = fork_point(source, &reference, base_name)
                .and_then(|fork| diff_files(At::Own(source), &format!("{fork}..{reference}")).ok())
                .unwrap_or_default();
            let (added, removed) = totals(&files);
            EarlierWork {
                name: reference.trim_start_matches("refs/").to_string(),
                reference,
                committed_ms: when.saturating_mul(1000),
                files: u32::try_from(files.len()).unwrap_or(u32::MAX),
                added,
                removed,
            }
        })
        .collect()
}

/// Cap a list at [`MAX_LIST`]: `(files, truncated)`.
pub fn capped(mut files: Vec<ChangedFile>) -> (Vec<ChangedFile>, bool) {
    let truncated = files.len() > MAX_LIST;
    files.truncate(MAX_LIST);
    (files, truncated)
}

/// The files of an earlier branch, against where it left `base_name`.
pub fn earlier_files(
    source: &UserRepo,
    reference: &str,
    base_name: &str,
) -> Result<(String, Vec<ChangedFile>), ApiError> {
    check_reference(source, reference)?;
    let fork = fork_point(source, reference, base_name)
        .ok_or_else(|| conflict(format!("{reference} has no earlier commit to compare with")))?;
    Ok((
        fork.clone(),
        diff_files(At::Own(source), &format!("{fork}..{reference}"))?,
    ))
}

/// Only a `refs/nanosb/<id>` (or `refs/nanosb-more/…`) that exists is read.
fn check_reference(source: &UserRepo, reference: &str) -> Result<(), ApiError> {
    let ok = (reference.starts_with("refs/nanosb/") || reference.starts_with("refs/nanosb-more/"))
        && !reference.contains("..")
        && git_out(
            At::Own(source),
            &[
                "rev-parse",
                "--verify",
                "-q",
                &format!("{reference}^{{commit}}"),
            ],
        )
        .is_some();
    if ok {
        Ok(())
    } else {
        Err(ApiError::new(
            ApiErrorCode::NotFound,
            format!("no earlier work {reference}"),
        ))
    }
}

/// What [`file_diff`] looks at.
#[derive(Clone, Copy)]
pub enum DiffOf<'a> {
    /// The clone, untracked files included.
    Clone(&'a Path),
    /// Earlier work in the project's repository.
    Earlier(&'a UserRepo),
}

/// One file's diff on the Changes screen (at most [`DIFF_LINES`]): in the
/// clone against `base` (an untracked file as `+` lines), or, for an
/// earlier branch, between its fork point and the ref. Only a listed path
/// is read.
pub fn file_diff(
    of: DiffOf<'_>,
    range: &str,
    listed: &[ChangedFile],
    path: &str,
) -> Result<FileDiff, ApiError> {
    if !listed.iter().any(|f| f.path == path) {
        return Err(ApiError::new(
            ApiErrorCode::NotFound,
            format!("{path} is not among the changes"),
        ));
    }
    let git = match of {
        DiffOf::Clone(clone) => Some(crate::commands::workspace::open_clone(clone)?),
        DiffOf::Earlier(_) => None,
    };
    let at = match (&git, of) {
        (Some(git), _) => At::Clone(git),
        (None, DiffOf::Earlier(source)) => At::Own(source),
        (None, DiffOf::Clone(_)) => return Err(ApiError::internal("no clone")),
    };
    if let DiffOf::Clone(root) = of {
        let tracked = git_out(at, &["ls-files", "--error-unmatch", "--", path]).is_some();
        if !tracked {
            return Ok(match read_untracked(root, path) {
                Some(text) => {
                    let mut lines: Vec<String> = text
                        .lines()
                        .take(DIFF_LINES + 1)
                        .map(|l| format!("+{l}"))
                        .collect();
                    let truncated = lines.len() > DIFF_LINES;
                    lines.truncate(DIFF_LINES);
                    FileDiff {
                        lines,
                        truncated,
                        binary: false,
                        folder: false,
                        note: None,
                    }
                }
                None => FileDiff {
                    lines: Vec::new(),
                    truncated: false,
                    binary: true,
                    folder: false,
                    note: None,
                },
            });
        }
    }
    let mut cmd = at.git();
    cmd.env("GIT_LITERAL_PATHSPECS", "1")
        .args(DIFF)
        .args([range, "--", path]);
    crate::commands::workspace::stream_diff(cmd, DIFF_LINES)
}

/// The full path of `path` in the clone, refusing one that leaves it.
pub fn path_in(clone: &Path, path: &str) -> Result<PathBuf, ApiError> {
    use std::path::Component;
    let rel = Path::new(path);
    if path.is_empty() || rel.components().any(|c| !matches!(c, Component::Normal(_))) {
        return Err(conflict(format!("{path} is not a path in the clone")));
    }
    Ok(clone.join(rel))
}

#[cfg(test)]
#[path = "branch_changes_tests.rs"]
pub(crate) mod tests;
