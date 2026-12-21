//! The sandbox panel's branch row, Changes screen and Create PR
//! (`branch_changes`, `pull_request`), for a Git repo pane.

use tauri::{AppHandle, Manager};
use tauri_plugin_opener::OpenerExt;

use super::workspace::{branch_target, BranchTarget, ChangedFile, FileDiff, Workspace};
use crate::branch_changes::{self as bc, BranchChanges, BranchSummary};
use crate::error::{ApiError, ApiErrorCode};
use crate::looks::Looks;
use crate::pull_request::{self as pr, PrInfo, PrRequest, PrResult};

async fn blocking<T: Send + 'static>(
    f: impl FnOnce() -> Result<T, ApiError> + Send + 'static,
) -> Result<T, ApiError> {
    tauri::async_runtime::spawn_blocking(f)
        .await
        .map_err(|e| ApiError::internal(format!("task failed: {e}")))?
}

fn target(app: &AppHandle, id: u32) -> Result<Option<BranchTarget>, ApiError> {
    branch_target(&app.state::<Workspace>(), id)
}

fn need(app: &AppHandle, id: u32) -> Result<BranchTarget, ApiError> {
    target(app, id)?.ok_or_else(|| {
        ApiError::new(
            ApiErrorCode::NotFound,
            "this pane has no branch: it is not a Git repo sandbox",
        )
    })
}

/// The pane's branch row (`None`: a Folder pane, or no clone or start commit).
pub fn branch(app: &AppHandle, id: u32) -> Result<Option<BranchSummary>, ApiError> {
    let Some(t) = target(app, id)? else {
        return Ok(None);
    };
    let files = bc::branch_files(&t.clone, &t.base)?;
    Ok(Some(bc::summary(
        &t.clone, &t.source, &t.base, &t.branch, &files,
    )))
}

/// The Changes screen of the pane's branch.
pub fn changes(app: &AppHandle, id: u32) -> Result<BranchChanges, ApiError> {
    let t = need(app, id)?;
    let files = bc::branch_files(&t.clone, &t.base)?;
    let summary = bc::summary(&t.clone, &t.source, &t.base, &t.branch, &files);
    let earlier = bc::earlier(&t.source, &summary.base_name, t.review_ref.as_deref());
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
    LOOKS.look(id, move || branch(&app, id)).await
}

#[tauri::command]
pub async fn pane_branch_changes(app: AppHandle, id: u32) -> Result<BranchChanges, ApiError> {
    static LOOKS: Looks<BranchChanges> = Looks::new();
    LOOKS.look(id, move || changes(&app, id)).await
}

/// The files of an earlier branch of the pane's project (`refs/nanosb/<id>`).
#[tauri::command]
pub async fn pane_earlier_files(
    app: AppHandle,
    id: u32,
    reference: String,
) -> Result<Vec<ChangedFile>, ApiError> {
    blocking(move || {
        let t = need(&app, id)?;
        let name = bc::base_name(&t.source, &t.base);
        let (_, files) = bc::earlier_files(&t.source, &reference, &name)?;
        Ok(bc::capped(files).0)
    })
    .await
}

/// One file's diff on the Changes screen: the branch against its start, or
/// (with `reference`) an earlier branch against where it left the project.
#[tauri::command]
pub async fn pane_branch_file_diff(
    app: AppHandle,
    id: u32,
    path: String,
    reference: Option<String>,
) -> Result<FileDiff, ApiError> {
    blocking(move || {
        let t = need(&app, id)?;
        match reference {
            None => {
                let files = bc::branch_files(&t.clone, &t.base)?;
                bc::file_diff(bc::DiffOf::Clone(&t.clone), &t.base, &files, &path)
            }
            Some(reference) => {
                let name = bc::base_name(&t.source, &t.base);
                let (fork, files) = bc::earlier_files(&t.source, &reference, &name)?;
                bc::file_diff(
                    bc::DiffOf::Earlier(&t.source),
                    &format!("{fork}..{reference}"),
                    &files,
                    &path,
                )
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
    path: String,
    reveal: bool,
) -> Result<(), ApiError> {
    let handle = app.clone();
    let full = blocking(move || {
        let t = need(&handle, id)?;
        let full = bc::path_in(&t.clone, &path)?;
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

/// The Create PR dialog's contents.
#[tauri::command]
pub async fn pane_pr_info(app: AppHandle, id: u32) -> Result<PrInfo, ApiError> {
    blocking(move || {
        let t = need(&app, id)?;
        let files = bc::branch_files(&t.clone, &t.base)?;
        let s = bc::summary(&t.clone, &t.source, &t.base, &t.branch, &files);
        Ok(pr::info(
            &t.clone,
            &t.source,
            &t.base,
            &t.branch,
            s.uncommitted,
            pr::find_gh().as_deref(),
        ))
    })
    .await
}

/// Create the pull request (or push and answer the compare page, which is
/// opened in the browser here).
#[tauri::command]
pub async fn pane_pr_create(app: AppHandle, id: u32, req: PrRequest) -> Result<PrResult, ApiError> {
    let handle = app.clone();
    let result = blocking(move || {
        let t = need(&handle, id)?;
        let files = bc::branch_files(&t.clone, &t.base)?;
        let s = bc::summary(&t.clone, &t.source, &t.base, &t.branch, &files);
        pr::create(
            &t.clone,
            &t.source,
            &t.branch,
            s.uncommitted,
            &req,
            pr::find_gh().as_deref(),
        )
    })
    .await?;
    if !result.created {
        app.opener()
            .open_url(&result.url, None::<&str>)
            .map_err(|e| ApiError::internal(format!("could not open the browser: {e}")))?;
    }
    Ok(result)
}
