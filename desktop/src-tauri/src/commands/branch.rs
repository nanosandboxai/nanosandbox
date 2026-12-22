//! The sandbox panel's changes for each repository, the Changes screen and
//! Create PR (`repos`, `branch_changes`, `pull_request`). `repo` in each command
//! is a repository's path in the project, `""` for a project that is one
//! ([`RepoChanges::repo`]); one the pane does not have is refused.

use std::path::PathBuf;

use tauri::{AppHandle, Emitter, Manager};
use tauri_plugin_opener::OpenerExt;

use super::workspace::{ChangedFile, FileDiff, Workspace};
use crate::branch_changes::{self as bc, BranchChanges, BranchSummary};
use crate::error::{ApiError, ApiErrorCode};
use crate::file_view::{self, FileView};
use crate::looks::Looks;
use crate::pull_request::{self as pr, PrInfo, PrRequest, PrResult, Push};
use crate::pushed::{self, OpenPr, Pushed};
use crate::repos::{self, BranchTarget, Group, Of, RepoChanges};

async fn blocking<T: Send + 'static>(
    f: impl FnOnce() -> Result<T, ApiError> + Send + 'static,
) -> Result<T, ApiError> {
    tauri::async_runtime::spawn_blocking(f)
        .await
        .map_err(|e| ApiError::internal(format!("task failed: {e}")))?
}

/// The app's data folder.
fn desktop() -> PathBuf {
    crate::persist::desktop_dir(&nanosb_host::supervisor::nanosb_home())
}

fn need(app: &AppHandle, id: u32, repo: &str) -> Result<BranchTarget, ApiError> {
    repos::target(&app.state::<Workspace>(), &desktop(), id, repo)
}

/// The changes of a pane, one group for each repository with some
/// ([`repos::changes`]); none for a pane with no project. `now`: also what is
/// left alone for a while ([`sandbox::looks`]).
#[tauri::command]
pub async fn pane_repos(
    app: AppHandle,
    id: u32,
    now: Option<bool>,
) -> Result<Vec<RepoChanges>, ApiError> {
    static LOOKS: Looks<Vec<RepoChanges>> = Looks::new();
    LOOKS
        .look(id, "", move || {
            let desktop = desktop();
            let groups = repos::groups(&app.state::<Workspace>(), &desktop, id)?;
            if now == Some(true) {
                for g in &groups {
                    if let Group::Repo(t) = g {
                        sandbox::looks::no_wait(&t.place.tree);
                    }
                }
            }
            let gh = pr::find_gh();
            Ok(repos::changes(&groups, &|t, on| {
                let pushed = pushed::from(&desktop, &t.sandbox, &t.repo, on)?;
                let app = app.clone();
                pushed::open_pr(&pushed, &t.pushes_from()?, gh.clone(), move || {
                    let _ = app.emit(crate::files_watch::FILES_EVENT, id);
                })
            }))
        })
        .await
}

/// The pane's branch row (`None`: a Folder pane, a project with several
/// repositories, or no clone or start commit).
pub fn branch(app: &AppHandle, id: u32) -> Result<Option<BranchSummary>, ApiError> {
    match need(app, id, "") {
        Ok(BranchTarget {
            of: Of::Folder(_), ..
        }) => Ok(None),
        Ok(t) => t.read().map(|(s, _, _)| Some(s)),
        Err(e) if e.code == ApiErrorCode::NotFound => {
            app.state::<Workspace>().sandbox_of(id).map(|_| None)
        }
        Err(e) => Err(e),
    }
}

/// The Changes screen of the branch of `repo`.
pub fn changes(app: &AppHandle, id: u32, repo: &str) -> Result<BranchChanges, ApiError> {
    let t = need(app, id, repo)?;
    let (summary, files, _) = t.read()?;
    let earlier = match &t.of {
        Of::Clone {
            source, review_ref, ..
        } => bc::earlier(source, &summary.base_name, review_ref.as_deref()),
        Of::Folder(_) => Vec::new(),
    };
    let (files, truncated) = bc::capped(files);
    Ok(BranchChanges {
        summary,
        files,
        truncated,
        earlier,
    })
}

#[tauri::command]
pub async fn pane_branch(app: AppHandle, id: u32) -> Result<Option<BranchSummary>, ApiError> {
    static LOOKS: Looks<Option<BranchSummary>> = Looks::new();
    LOOKS.look(id, "", move || branch(&app, id)).await
}

#[tauri::command]
pub async fn pane_branch_changes(
    app: AppHandle,
    id: u32,
    repo: String,
) -> Result<BranchChanges, ApiError> {
    static LOOKS: Looks<BranchChanges> = Looks::new();
    let key = repo.clone();
    LOOKS.look(id, &key, move || changes(&app, id, &repo)).await
}

/// The files of an earlier branch of the pane's project (`refs/nanosb/<id>`).
#[tauri::command]
pub async fn pane_earlier_files(
    app: AppHandle,
    id: u32,
    repo: String,
    reference: String,
) -> Result<Vec<ChangedFile>, ApiError> {
    blocking(move || {
        let t = need(&app, id, &repo)?;
        let name = t.base_name();
        let (_, files) = bc::earlier_files(t.source()?, &reference, &name)?;
        Ok(bc::capped(files).0)
    })
    .await
}

/// One file's diff on the Changes screen: the branch of `repo` against its
/// start (a file with no repository: as the panel shows it), or
/// (with `reference`) an earlier branch against where it left the project.
#[tauri::command]
pub async fn pane_branch_file_diff(
    app: AppHandle,
    id: u32,
    repo: String,
    path: String,
    reference: Option<String>,
) -> Result<FileDiff, ApiError> {
    blocking(move || {
        let desktop = desktop();
        let group = repos::group(&app.state::<Workspace>(), &desktop, id, &repo)?;
        match (group, reference) {
            (Group::Repo(t), None) => t.file_diff(&path),
            (Group::Files(f), None) => f.file_diff(&path),
            (Group::Files(_), Some(_)) => Err(ApiError::new(
                ApiErrorCode::NotFound,
                "these files have no branch",
            )),
            (Group::Repo(t), Some(reference)) => {
                let name = t.base_name();
                let (fork, files) = bc::earlier_files(t.source()?, &reference, &name)?;
                bc::file_diff(
                    bc::DiffOf::Earlier(t.source()?),
                    &format!("{fork}..{reference}"),
                    &files,
                    &path,
                )
            }
        }
    })
    .await
}

/// A changed file of `repo` as the file view shows it (sketch 3q): `whole` or
/// the changes only; with `reference`, of an earlier branch.
#[tauri::command]
pub async fn pane_file_view(
    app: AppHandle,
    id: u32,
    repo: String,
    path: String,
    whole: bool,
    reference: Option<String>,
) -> Result<FileView, ApiError> {
    blocking(move || {
        let desktop = desktop();
        let group = repos::group(&app.state::<Workspace>(), &desktop, id, &repo)?;
        match (group, reference) {
            (Group::Repo(t), None) => t.file_view(&path, whole),
            (Group::Files(f), None) => f.file_view(&path),
            (Group::Files(_), Some(_)) => Err(ApiError::new(
                ApiErrorCode::NotFound,
                "these files have no branch",
            )),
            (Group::Repo(t), Some(reference)) => {
                let source = t.source()?;
                let (fork, files) = bc::earlier_files(source, &reference, &t.base_name())?;
                let file = file_view::listed(&files, &path)?;
                let range = format!("{fork}..{reference}");
                let at = nanosb_host::gitcmd::At::Own(source);
                Ok(FileView::of(
                    file,
                    file_view::git_diff(at, &range, &path, whole)?,
                ))
            }
        }
    })
    .await
}

/// Open a file of the pane's clone with the system's default app, or
/// (`reveal`) show it in Finder / the file manager.
#[tauri::command]
pub async fn pane_branch_open(
    app: AppHandle,
    id: u32,
    repo: String,
    path: String,
    reveal: bool,
) -> Result<(), ApiError> {
    let handle = app.clone();
    let full = blocking(move || {
        let group = repos::group(&handle.state::<Workspace>(), &desktop(), id, &repo)?;
        let folder = match &group {
            Group::Repo(t) => &t.place.tree,
            Group::Files(f) => &f.folder,
        };
        let full = bc::path_in(folder, &path)?;
        if full.symlink_metadata().is_err() {
            return Err(ApiError::new(
                ApiErrorCode::NotFound,
                format!("{path} is not in the clone (deleted?)"),
            ));
        }
        Ok(full)
    })
    .await?;
    let opener = app.opener();
    let done = if reveal {
        opener.reveal_item_in_dir(&full)
    } else {
        opener.open_path(full.to_string_lossy(), None::<&str>)
    };
    done.map_err(|e| ApiError::internal(format!("could not open {}: {e}", full.display())))
}

/// The Create PR dialog's contents for `repo`.
#[tauri::command]
pub async fn pane_pr_info(app: AppHandle, id: u32, repo: String) -> Result<PrInfo, ApiError> {
    blocking(move || {
        let t = need(&app, id, &repo)?;
        let known = |on: &str| pushed::from(&desktop(), &t.sandbox, &t.repo, on);
        pr::info(&t, &pr::Tools::find(), known)
    })
    .await
}

/// Create the pull request of `repo` (or push and answer the compare page, which
/// is opened in the browser here).
#[tauri::command]
pub async fn pane_pr_create(
    app: AppHandle,
    id: u32,
    repo: String,
    req: PrRequest,
) -> Result<PrResult, ApiError> {
    let handle = app.clone();
    let result = blocking(move || {
        let t = need(&handle, id, &repo)?;
        let known = pushed::from(&desktop(), &t.sandbox, &t.repo, &req.branch);
        let note = |what: &Pushed, pr| pushed::note(&desktop(), &t.sandbox, what, pr);
        let last = std::cell::RefCell::new(None);
        let tools = pr::Tools::find();
        let result = pr::create(&t, &req, &tools, known.as_ref(), &|what| {
            note(what, None);
            last.replace(Some(what.clone()));
        })?;
        if let (Some(what), Some(open)) = (last.take(), OpenPr::at(&result.url)) {
            note(&what, Some(open));
        }
        Ok(result)
    })
    .await?;
    if !result.created {
        app.opener()
            .open_url(&result.url, None::<&str>)
            .map_err(|e| ApiError::internal(format!("could not open the browser: {e}")))?;
    }
    Ok(result)
}

/// The push of Create PR without the pull request: what is committed on the
/// branch `shown` of `repo`, which was at the commit `head`. Refused when that
/// holds files the panel does not list. `new_branch`: see
/// [`PrRequest::new_branch`]; none is needed for one that was pushed before.
/// Returns the name of the branch on GitHub.
#[tauri::command]
pub async fn pane_push_branch(
    app: AppHandle,
    id: u32,
    repo: String,
    shown: String,
    head: String,
    new_branch: Option<String>,
) -> Result<String, ApiError> {
    blocking(move || {
        let t = need(&app, id, &repo)?;
        let (_, files, _) = t.read()?;
        let review = t.review()?;
        if review.head != head {
            let why = format!("{}.", sandbox::folder_repo::NEW_COMMITS);
            return Err(ApiError::new(ApiErrorCode::Conflict, why));
        }
        review.is_shown_by(&files)?;
        let known = pushed::from(&desktop(), &t.sandbox, &t.repo, &shown);
        let what = Push {
            shown: &shown,
            head: &head,
            new_branch: new_branch.as_deref(),
            commit: None,
            confirmed: &[],
        };
        let (done, _) = pr::push(&t, what, &pr::Tools::find(), known.as_ref())?;
        pushed::note(&desktop(), &t.sandbox, &done, None);
        let _ = app.emit(crate::files_watch::FILES_EVENT, id);
        Ok(done.branch)
    })
    .await
}
