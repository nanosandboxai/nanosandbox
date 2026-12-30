//! The sandbox panel's changes for each repository, the Changes screen and
//! Create PR (`repos`, `branch_changes`, `pull_request`). `repo` in each command
//! is a repository's path in the project, `""` for a project that is one
//! ([`RepoChanges::repo`]); one the pane does not have is refused.

use std::path::PathBuf;

use tauri::{AppHandle, Emitter, Manager};
use tauri_plugin_opener::OpenerExt;

use super::workspace::{ChangedFile, Workspace};
use crate::branch_changes::{self as bc, BranchChanges};
use crate::commit::{self, Committed};
use crate::edit_file::{self, OpenedFile, SavedFile};
use crate::error::{ApiError, ApiErrorCode};
use crate::file_history::{self, FileHistory};
use crate::file_view::{self, FileContent, FileView};
use crate::guest_files;
use crate::looks::Looks;
use crate::pull_request::{self as pr, PrInfo, PrRequest, PrResult, Push};
use crate::pushed::{self, OpenPr, Pushed};
use crate::repos::{self, BranchTarget, Group, Of, RepoChanges};
use crate::save_out::{self, SaveResult, UnsavedFiles};
use crate::watchers::Watchers;

async fn blocking<T: Send + 'static>(
    f: impl FnOnce() -> Result<T, ApiError> + Send + 'static,
) -> Result<T, ApiError> {
    tauri::async_runtime::spawn_blocking(f)
        .await
        .map_err(|e| ApiError::internal(format!("task failed: {e}")))?
}

/// The app's data folder.
pub(crate) fn desktop() -> PathBuf {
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
            let work = app.state::<Workspace>().work_of(id)?;
            if work.folder.is_none() && work.project.is_none() {
                return guest_changes(&app, &work.sandbox);
            }
            let groups = repos::groups(&app.state::<Workspace>(), &desktop, id)?;
            if now == Some(true) {
                for g in &groups {
                    if let Group::Repo(t) = g {
                        sandbox::looks::no_wait(&t.place.tree);
                    }
                }
            }
            let gh = pr::find_gh();
            let mut all = repos::changes(&groups, &|t, on| {
                let pushed = pushed::from(&desktop, &t.sandbox, &t.repo, on)?;
                let app = app.clone();
                pushed::open_pr(&pushed, &t.pushes_from()?, gh.clone(), move || {
                    let _ = app.emit(crate::files_watch::FILES_EVENT, id);
                })
            });
            // An open pull request: has the branch moved on since the push?
            for rc in all.iter_mut().filter(|rc| rc.pr.is_some()) {
                let t = groups.iter().find_map(|g| match g {
                    Group::Repo(t) if t.repo == rc.repo => Some(t),
                    _ => None,
                });
                let p = t.and_then(|t| pushed::from(&desktop, &t.sandbox, &t.repo, &rc.branch));
                rc.unpushed = p.is_some_and(|p| !p.tip.is_empty() && p.tip != rc.head);
            }
            Ok(all)
        })
        .await
}

/// The files of a sandbox with no project, one group per top folder; a
/// sandbox that isn't running says why, one with nothing yet is one empty
/// group.
fn guest_changes(app: &AppHandle, sandbox: &str) -> Result<Vec<RepoChanges>, ApiError> {
    let (client, _) = super::sandboxes::connect(app)?;
    let running = client
        .get(sandbox)
        .map(|i| i.state == nanosb_protocol::SandboxState::Running && !i.paused && !i.held)
        .unwrap_or(false);
    if !running {
        return Ok(guest_files::unasked(guest_files::NOT_RUNNING));
    }
    let listing = guest_files::list(&client, sandbox)?;
    let mut groups = guest_files::groups(&listing);
    let desktop = desktop();
    for g in &mut groups {
        let saved = save_out::last(&desktop, sandbox, &g.repo);
        let files = save_out::of_group(&listing, &g.repo);
        g.unsaved = save_out::changed_since(saved.as_ref(), &files);
        g.saved_to = saved.map(|s| s.dest);
    }
    Ok(match groups.is_empty() {
        true => guest_files::unasked_empty(),
        false => groups,
    })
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
        let work = app.state::<Workspace>().work_of(id)?;
        if work.folder.is_none() && work.project.is_none() {
            let (client, _) = super::sandboxes::connect(&app)?;
            super::sandboxes::refuse_paused(&client, &work.sandbox, "open its files")?;
            return guest_files::file_view(&client, &work.sandbox, &path);
        }
        let group = repos::group(&app.state::<Workspace>(), &desktop, id, &repo)?;
        match (group, reference) {
            (Group::Repo(t), None) => t.file_view(&path, whole),
            (Group::Files(f), None) => f.file_view(&path, whole),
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

/// Run `f` where the history of a file of `repo` is read, up to which commit:
/// the pane's branch, or (with `reference`) an earlier one.
fn in_history<T>(
    app: &AppHandle,
    id: u32,
    repo: &str,
    reference: Option<&str>,
    f: impl FnOnce(nanosb_host::gitcmd::At<'_>, &str) -> Result<T, ApiError>,
) -> Result<T, ApiError> {
    use nanosb_host::gitcmd::At;
    let none = || ApiError::new(ApiErrorCode::NotFound, "these files have no history");
    let work = app.state::<Workspace>().work_of(id)?;
    if work.folder.is_none() && work.project.is_none() {
        return Err(none());
    }
    match repos::group(&app.state::<Workspace>(), &desktop(), id, repo)? {
        Group::Files(_) => Err(none()),
        Group::Repo(t) => match reference {
            Some(reference) => {
                let source = t.source()?;
                bc::check_reference(source, reference)?;
                f(At::Own(source), reference)
            }
            None => f(At::Clone(&super::workspace::open_clone(&t.place)?), "HEAD"),
        },
    }
}

/// The last commits that touched a file of `repo` ([`file_history::list`]).
#[tauri::command]
pub async fn pane_file_history(
    app: AppHandle,
    id: u32,
    repo: String,
    path: String,
    reference: Option<String>,
) -> Result<FileHistory, ApiError> {
    blocking(move || {
        in_history(&app, id, &repo, reference.as_deref(), |at, rev| {
            file_history::list(at, rev, &path)
        })
    })
    .await
}

/// What one commit of that history did to the file ([`file_history::change`]).
#[tauri::command]
pub async fn pane_file_commit(
    app: AppHandle,
    id: u32,
    repo: String,
    path: String,
    commit: String,
    reference: Option<String>,
) -> Result<FileContent, ApiError> {
    blocking(move || {
        in_history(&app, id, &repo, reference.as_deref(), |at, rev| {
            file_history::change(at, rev, &commit, &path)
        })
    })
    .await
}

/// A file of the pane as the editor drawer opens it (`repo` and `path` as
/// [`pane_file_view`] takes them; with `reference`, of an earlier branch,
/// read-only): where the file view reads it, compared with what the Changes
/// screen compares it with ([`edit_file::open_in`]). A sandbox with no project:
/// read from the guest, read-only while it is not running.
#[tauri::command]
pub async fn pane_file_open(
    app: AppHandle,
    id: u32,
    repo: String,
    path: String,
    reference: Option<String>,
) -> Result<OpenedFile, ApiError> {
    blocking(move || {
        let work = app.state::<Workspace>().work_of(id)?;
        let removing = app.state::<Watchers>().removing(&work.sandbox);
        if work.folder.is_none() && work.project.is_none() {
            let (client, _) = super::sandboxes::connect(&app)?;
            if let Some(why) = guest_files::edit_off(&client, &work.sandbox) {
                return Ok(edit_file::unread(&path, why));
            }
            let (size, bytes) =
                guest_files::read_whole(&client, &work.sandbox, &path, file_view::MAX_BYTES)?;
            let o = edit_file::opened(&path, bytes.as_deref(), size, None, None);
            return Ok(edit_file::while_removing(o, removing));
        }
        let group = repos::group(&app.state::<Workspace>(), &desktop(), id, &repo)?;
        let o = edit_file::open_in(&group, &path, reference.as_deref())?;
        Ok(edit_file::while_removing(o, removing))
    })
    .await
}

/// Save `text` as a file of the pane, only when it still has the `sha256`
/// it was opened with (`force`: whatever it holds); else a `Conflict`
/// ([`edit_file::CHANGED`]) and nothing changes. Written where it was read,
/// never through a link ([`edit_file::save_in`]); a sandbox with no project:
/// in the guest, as its workload user ([`guest_files::write`]). Refused
/// while the app removes the sandbox ([`edit_file::BEING_REMOVED`]).
#[tauri::command]
pub async fn pane_file_save(
    app: AppHandle,
    id: u32,
    repo: String,
    path: String,
    text: String,
    sha256: String,
    force: bool,
) -> Result<SavedFile, ApiError> {
    blocking(move || {
        // The edit rules hold whatever `force` says: it only skips the hash.
        edit_file::check_text(&text)?;
        let expect = (!force).then_some(sha256.as_str());
        let work = app.state::<Workspace>().work_of(id)?;
        // Not into a clone or folder the remove is saving and deleting.
        edit_file::refuse_removing(app.state::<Watchers>().removing(&work.sandbox))?;
        if work.folder.is_none() && work.project.is_none() {
            let (client, _) = super::sandboxes::connect(&app)?;
            super::sandboxes::refuse_paused(&client, &work.sandbox, "save its files")?;
            if let Some(why) = guest_files::edit_off(&client, &work.sandbox) {
                return Err(ApiError::new(ApiErrorCode::Conflict, why));
            }
            let sha256 = guest_files::write(&client, &work.sandbox, &path, &text, expect)?;
            return Ok(SavedFile { sha256 });
        }
        let group = repos::group(&app.state::<Workspace>(), &desktop(), id, &repo)?;
        edit_file::save_in(&group, &path, &text, expect)
    })
    .await
}

/// Commit `paths` of `repo` (relative to it) with `message`: only for a
/// repository the app cloned, as they are in its working tree, by the user's
/// own git name ([`commit::commit_in`]). The panel's row is read again.
#[tauri::command]
pub async fn pane_commit(
    app: AppHandle,
    id: u32,
    repo: String,
    paths: Vec<String>,
    message: String,
) -> Result<Committed, ApiError> {
    blocking(move || {
        let sandbox = app.state::<Workspace>().sandbox_of(id)?;
        edit_file::refuse_removing(app.state::<Watchers>().removing(&sandbox))?;
        let group = repos::group(&app.state::<Workspace>(), &desktop(), id, &repo)?;
        let done = match group {
            Group::Repo(t) => commit::commit_in(&t, &paths, &message),
            Group::Files(_) => Err(ApiError::new(
                ApiErrorCode::InvalidInput,
                "These files are not in a repository.",
            )),
        }?;
        let _ = app.emit(crate::files_watch::FILES_EVENT, id);
        Ok(done)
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

/// Event of a save's progress: [`SaveProgress`].
pub const SAVE_EVENT: &str = "app://save-progress";

/// How far a save is.
#[derive(Debug, Clone, serde::Serialize, ts_rs::TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct SaveProgress {
    pub id: u32,
    pub group: String,
    #[ts(type = "number")]
    pub done: u64,
    #[ts(type = "number")]
    pub total: u64,
}

/// The saves under way, by pane and group: their Cancel.
type Cancels =
    std::collections::HashMap<(u32, String), std::sync::Arc<std::sync::atomic::AtomicBool>>;
static SAVING: std::sync::LazyLock<std::sync::Mutex<Cancels>> =
    std::sync::LazyLock::new(Default::default);

/// Save a group of a sandbox with no project into the folder `dest` (none:
/// where it was saved last, *Save again*), as a folder of the group's name.
#[tauri::command]
pub async fn pane_save_files(
    app: AppHandle,
    id: u32,
    group: String,
    dest: Option<String>,
    replace: Vec<String>,
) -> Result<SaveResult, ApiError> {
    blocking(move || {
        let work = app.state::<Workspace>().work_of(id)?;
        if work.folder.is_some() || work.project.is_some() {
            return Err(ApiError::new(
                ApiErrorCode::Conflict,
                "This sandbox's files are in a project on this computer.",
            ));
        }
        let result = save_group(&app, &work.sandbox, id, &group, dest, &replace)?;
        if result.differs.is_empty() {
            let _ = app.emit(crate::files_watch::FILES_EVENT, id);
        }
        Ok(result)
    })
    .await
}

/// [`pane_save_files`] by the sandbox's name (Save and remove, 3n).
#[tauri::command]
pub async fn sandbox_save_files(
    app: AppHandle,
    name: String,
    group: String,
    dest: Option<String>,
    replace: Vec<String>,
) -> Result<SaveResult, ApiError> {
    blocking(move || save_group(&app, &name, u32::MAX, &group, dest, &replace)).await
}

/// Save `group` of `sandbox`; `id`: its pane, for progress and Cancel.
fn save_group(
    app: &AppHandle,
    sandbox: &str,
    id: u32,
    group: &str,
    dest: Option<String>,
    replace: &[String],
) -> Result<SaveResult, ApiError> {
    if !save_out::valid_group(group) {
        return Err(ApiError::new(
            ApiErrorCode::NotFound,
            format!("{group} is not a folder of the sandbox's files"),
        ));
    }
    let desktop = desktop();
    let parent = match dest {
        Some(d) => PathBuf::from(d),
        None => save_out::last(&desktop, sandbox, group)
            .and_then(|s| PathBuf::from(s.dest).parent().map(PathBuf::from))
            .ok_or_else(|| {
                ApiError::new(
                    ApiErrorCode::NotFound,
                    "These files were not saved before: choose a folder.",
                )
            })?,
    };
    let (client, _) = super::sandboxes::connect(app)?;
    super::sandboxes::refuse_paused(&client, sandbox, "save its files")?;
    let listing = guest_files::list(&client, sandbox)?;
    let files = save_out::of_group(&listing, group);
    if files.is_empty() {
        return Err(ApiError::new(
            ApiErrorCode::NotFound,
            format!("The sandbox has no files in {group} now."),
        ));
    }
    let previous = save_out::last(&desktop, sandbox, group);
    let cancel = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let key = (id, group.to_string());
    {
        let mut all = SAVING.lock().unwrap_or_else(|e| e.into_inner());
        if all.contains_key(&key) {
            return Err(ApiError::new(
                ApiErrorCode::Conflict,
                "These files are being saved already.",
            ));
        }
        all.insert(key.clone(), cancel.clone());
    }
    let from = save_out::Guest {
        client: &client,
        sandbox,
    };
    let progress = |done: u64, total: u64| {
        let _ = app.emit(
            SAVE_EVENT,
            SaveProgress {
                id,
                group: group.to_string(),
                done,
                total,
            },
        );
    };
    let done = save_out::save(
        &from,
        &listing.home,
        sandbox,
        group,
        &files,
        &parent,
        previous.as_ref(),
        replace,
        save_out::MAX_BYTES,
        &cancel,
        &progress,
    );
    SAVING
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&key);
    let (mut result, saved) = done?;
    result.left_out = guest_files::left_out(&client, sandbox, group);
    if result.differs.is_empty() {
        if let Err(e) = save_out::remember(&desktop, sandbox, group, saved) {
            eprintln!("nanosb-desktop: where {group} was saved is not kept: {e}");
        }
    }
    Ok(result)
}

/// How long a remove waits for a running sandbox to list its files.
pub const ASK_BEFORE_REMOVE: std::time::Duration = std::time::Duration::from_secs(5);

/// Of `names`, the sandboxes with no project whose files would be lost.
#[tauri::command]
pub async fn sandboxes_unsaved_files(
    app: AppHandle,
    names: Vec<String>,
) -> Result<Vec<UnsavedFiles>, ApiError> {
    blocking(move || {
        let (client, _) = super::sandboxes::connect(&app)?;
        let infos = client.list(true)?;
        let desktop = desktop();
        let mut asks = Vec::new();
        for name in names {
            let Some(info) = infos.iter().find(|i| i.name == name) else {
                continue;
            };
            // A project's work is saved by the remove itself.
            if info.labels.contains_key(crate::dto::label_keys::PROJECT) {
                continue;
            }
            let running =
                info.state == nanosb_protocol::SandboxState::Running && !info.paused && !info.held;
            let (tx, rx) = std::sync::mpsc::channel();
            if running {
                let client = client.clone();
                let n = name.clone();
                std::thread::spawn(move || {
                    let _ = tx.send(guest_files::list(&client, &n).ok());
                });
            }
            asks.push((name, running.then_some(rx)));
        }
        let until = std::time::Instant::now() + ASK_BEFORE_REMOVE;
        let mut out = Vec::new();
        for (name, rx) in asks {
            let listing = rx.and_then(|rx| {
                rx.recv_timeout(until.saturating_duration_since(std::time::Instant::now()))
                    .ok()
                    .flatten()
            });
            out.extend(save_out::unsaved_of(&desktop, &name, listing.as_ref()));
        }
        Ok(out)
    })
    .await
}

/// Show where a group was saved last, in Finder or the file manager.
#[tauri::command]
pub async fn pane_saved_reveal(app: AppHandle, id: u32, group: String) -> Result<(), ApiError> {
    let sandbox = app.state::<Workspace>().work_of(id)?.sandbox;
    let saved = save_out::last(&desktop(), &sandbox, &group)
        .ok_or_else(|| ApiError::new(ApiErrorCode::NotFound, "These files were not saved yet."))?;
    app.opener()
        .reveal_item_in_dir(&saved.dest)
        .map_err(|e| ApiError::internal(format!("could not show {}: {e}", saved.dest)))
}

/// Stop a save under way; nothing of it is kept.
#[tauri::command]
pub fn pane_save_cancel(id: u32, group: String) {
    if let Some(c) = SAVING
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&(id, group))
    {
        c.store(true, std::sync::atomic::Ordering::Relaxed);
    }
}
