//! Volumes view (sketch screen 5, lower half): list, create, remove, browse; and for
//! shared volumes save, versions, restore and copy.
//!
//! The runtime's volume registry is global (`$NANOSB_HOME/volumes`) and the
//! helper serves the host-level volume verbs itself (no sandbox name), so
//! none of this needs a running sandbox. The helper refuses to remove a
//! volume a running sandbox mounts (`invalid_state` → [`ApiErrorCode::Conflict`]).
//! "Mounted in" comes from each sandbox's `config.json` mounts
//! ([`nanosb_host::mounts::read_mounts`]).

use std::path::{Path, PathBuf};

use nanosb_client::protocol::{
    CheckpointReason, SandboxInfo, SandboxState, VolumeCheckpointInfo, VolumeInfo, VolumeSpec,
};
use nanosb_client::SandboxClient;
use nanosb_host::mounts::{read_mounts, SandboxMount};
use serde::Serialize;
use tauri::AppHandle;
use tauri_plugin_opener::OpenerExt;
use ts_rs::TS;

use super::sandboxes::{blocking, connect, require_cap};
use crate::error::{ApiError, ApiErrorCode};

/// The capability of a helper that serves volumes without a sandbox.
pub const HOST_VOLUMES_CAP: &str = "host_volumes";

/// Why volumes fail on a helper from before `host_volumes` (the app never
/// restarts the shared helper itself).
pub const OLD_HELPER: &str = "The running runtime helper is older than this app and can't manage volumes without a sandbox. Restart the runtime helper to update it.";

/// The helper advertises `volumes` and the name-less form (`host_volumes`).
fn require_host_volumes(capabilities: &[String]) -> Result<(), ApiError> {
    require_cap(capabilities, "volumes")?;
    if capabilities.iter().any(|c| c == HOST_VOLUMES_CAP) {
        Ok(())
    } else {
        Err(ApiError::new(ApiErrorCode::Conflict, OLD_HELPER))
    }
}

/// A volume call's error, with an old helper's "sandbox name is required"
/// (sent as `internal`; as `bad_request` since 0.4.0, which the app counts as
/// internal too) turned into [`OLD_HELPER`].
fn volume_error(e: nanosb_client::Error) -> ApiError {
    let err = ApiError::from(e);
    if err.code == ApiErrorCode::Internal && err.message.contains("sandbox name is required") {
        ApiError::new(ApiErrorCode::Conflict, OLD_HELPER)
    } else {
        err
    }
}

/// What a volume is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub enum VolumeKind {
    /// A disk that the runtime makes and keeps saved versions of
    /// (`docs/decisions/shared-volumes.md`).
    Shared,
    DiskImage,
    Folder,
}

/// One volume row.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct VolumeRow {
    pub name: String,
    pub kind: VolumeKind,
    /// `dir` or `disk-image · <fstype>`.
    pub backing: String,
    /// The backing host directory or image file.
    pub host_path: Option<String>,
    #[ts(type = "number")]
    pub used_bytes: u64,
    /// The size of the disk; a folder has none.
    #[ts(type = "number | null")]
    pub quota_bytes: Option<u64>,
    /// `sandbox:/guest/path` for every sandbox that mounts it.
    pub mounted_in: Vec<String>,
    /// The folder of the project whose home this shared volume is.
    pub home_of: Option<String>,
    /// The running sandbox that writes to this shared volume.
    pub written_by: Option<String>,
    /// Its newest saved version (shared volumes).
    #[ts(type = "number | null")]
    pub saved_at_ms: Option<u64>,
    /// Why its saved versions could not be read.
    pub versions_error: Option<String>,
}

/// A saved version of a shared volume.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct VolumeVersion {
    pub id: String,
    #[ts(type = "number")]
    pub saved_at_ms: u64,
    /// It stays until the volume is removed; the oldest of the others go when there
    /// are many.
    pub kept: bool,
    /// What the user should know: the last changes may be missing.
    pub notice: Option<String>,
}

impl From<VolumeCheckpointInfo> for VolumeVersion {
    fn from(c: VolumeCheckpointInfo) -> Self {
        Self {
            id: c.id,
            saved_at_ms: c.created_at_ms,
            kept: c.reason == CheckpointReason::Manual,
            notice: c.notice,
        }
    }
}

/// `dir`, or `disk-image · ext4`.
pub fn backing(v: &VolumeInfo) -> String {
    match (&v.disk_image, &v.fstype) {
        (Some(_), Some(fs)) => format!("disk-image · {fs}"),
        (Some(_), None) => "disk-image".to_string(),
        (None, _) => "dir".to_string(),
    }
}

/// A sandbox that has the shared volume `volume` attached.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SharedUser {
    pub sandbox: String,
    pub volume: String,
    pub guest_path: String,
    /// It runs, and may write.
    pub writes: bool,
}

/// The shared volumes that `sandboxes` under `root` have, from their `config.json`. By
/// name: the disk of one that only reads is a copy of its own.
pub fn shared_users(root: &Path, sandboxes: &[SandboxInfo]) -> Vec<SharedUser> {
    let mut out = Vec::new();
    for sandbox in sandboxes {
        let file = nanosb_protocol::dir_of(root, &sandbox.name).join("config.json");
        // (`read_mounts` says when one cannot be read.)
        let config = std::fs::read(file)
            .ok()
            .and_then(|text| serde_json::from_slice::<serde_json::Value>(&text).ok());
        let mounts = config.as_ref().and_then(|c| c["mounts"].as_array());
        for mount in mounts.into_iter().flatten() {
            let text = |key: &str| mount[key].as_str().map(str::to_string);
            if let (Some(volume), Some(guest_path)) = (text("volume"), text("container_path")) {
                let runs = matches!(
                    sandbox.state,
                    SandboxState::Starting | SandboxState::Running
                );
                out.push(SharedUser {
                    sandbox: sandbox.name.clone(),
                    volume,
                    guest_path,
                    writes: runs && mount["readonly"].as_bool() != Some(true),
                });
            }
        }
    }
    out
}

/// The row of `v`, with the sandboxes that have it.
pub fn row(v: VolumeInfo, mounts: &[SandboxMount], users: &[SharedUser]) -> VolumeRow {
    let host_path = v.disk_image.clone().or_else(|| v.dir.clone());
    let at = |sandbox: &str, path: &str| format!("{sandbox}:{path}");
    let kind = match (v.managed, &v.disk_image) {
        (true, _) => VolumeKind::Shared,
        (false, Some(_)) => VolumeKind::DiskImage,
        (false, None) => VolumeKind::Folder,
    };
    let users: Vec<&SharedUser> = users
        .iter()
        .filter(|u| v.managed && u.volume == v.name)
        .collect();
    let mounted_in = if v.managed {
        users
            .iter()
            .map(|u| at(&u.sandbox, &u.guest_path))
            .collect()
    } else {
        mounts
            .iter()
            .filter(|m| host_path.as_deref() == Some(m.host_path.as_str()))
            .map(|m| at(&m.sandbox, &m.guest_path))
            .collect()
    };
    VolumeRow {
        backing: backing(&v),
        written_by: users.iter().find(|u| u.writes).map(|u| u.sandbox.clone()),
        kind,
        name: v.name,
        host_path,
        used_bytes: v.used_bytes,
        quota_bytes: v.quota_bytes,
        mounted_in,
        home_of: v.home_of,
        saved_at_ms: None,
        versions_error: None,
    }
}

/// Every volume in the host registry, with the sandboxes that have each and, for a
/// shared one, when it was last saved.
pub fn list(
    client: &SandboxClient,
    capabilities: &[String],
    sandboxes_root: &Path,
) -> Result<Vec<VolumeRow>, ApiError> {
    require_host_volumes(capabilities)?;
    let volumes = client.volume_list().map_err(volume_error)?;
    let sandboxes = client.list(true)?;
    let names: Vec<String> = sandboxes.iter().map(|i| i.name.clone()).collect();
    let mounts = read_mounts(sandboxes_root, &names);
    let users = shared_users(sandboxes_root, &sandboxes);
    let mut rows = Vec::new();
    for volume in volumes {
        let mut row = row(volume, &mounts, &users);
        if row.kind == VolumeKind::Shared {
            match client.volume_checkpoints(&row.name).map_err(ApiError::from) {
                // Newest first.
                Ok(saved) => row.saved_at_ms = saved.first().map(|c| c.created_at_ms),
                // Removed since the list was read.
                Err(e) if e.code == ApiErrorCode::NotFound => continue,
                Err(e) if e.code == ApiErrorCode::RuntimeUnavailable => return Err(e),
                Err(e) => row.versions_error = Some(e.message),
            }
        }
        rows.push(row);
    }
    Ok(rows)
}

/// Canonical form of `p` when it exists, else `p` as given.
/// `p` canonicalised (without Windows' `\\?\` prefix, so it compares with
/// and shows like the paths the user picks), or as given when that fails.
fn canonical(p: &Path) -> PathBuf {
    std::fs::canonicalize(p)
        .map(|c| nanosb_platform::path::simplify(&c))
        .unwrap_or_else(|_| p.to_path_buf())
}

/// `p` (absolute, no `..`) with its nearest existing ancestor canonicalised
/// and the missing rest re-appended, so a symlinked parent resolves.
fn canonical_missing(p: &Path) -> PathBuf {
    let mut rest = Vec::new();
    let mut cur = p;
    while !cur.exists() {
        match (cur.parent(), cur.file_name()) {
            (Some(parent), Some(name)) => {
                rest.push(name.to_os_string());
                cur = parent;
            }
            _ => return p.to_path_buf(),
        }
    }
    let mut out = canonical(cur);
    out.extend(rest.iter().rev());
    out
}

/// Check an "Existing folder" for a volume and return the path to send:
/// absolute; canonicalised when it exists (and then a directory), else its
/// nearest existing ancestor canonicalised with the rest re-appended; never the
/// filesystem root, the user's home itself, or anything inside
/// `nanosb_home` (the app's and runtime's own state).
pub fn check_external_dir(
    dir: &str,
    nanosb_home: &Path,
    home: Option<&Path>,
) -> Result<String, ApiError> {
    let refuse = |m: String| Err(ApiError::new(ApiErrorCode::Conflict, m));
    let raw = Path::new(dir.trim());
    if !raw.is_absolute() {
        return refuse(format!(
            "The volume folder must be an absolute path, not '{}'.",
            dir.trim()
        ));
    }
    // A folder that does not exist yet is not canonicalised, so `..` could
    // walk it into the state; existing ones resolve it below.
    if !raw.exists()
        && raw
            .components()
            .any(|c| c == std::path::Component::ParentDir)
    {
        return refuse(format!(
            "The volume folder can't contain '..': '{}'.",
            raw.display()
        ));
    }
    let path = if raw.exists() {
        if !raw.is_dir() {
            return refuse(format!(
                "'{}' exists and is not a folder; choose a folder.",
                raw.display()
            ));
        }
        canonical(raw)
    } else {
        canonical_missing(raw)
    };
    if path.parent().is_none() {
        return refuse("A volume can't use the filesystem root; choose a folder inside it.".into());
    }
    if let Some(home) = home {
        if path == canonical(home) || path == home {
            return refuse(
                "A volume can't use your whole home folder; choose a folder inside it.".into(),
            );
        }
    }
    let state = canonical(nanosb_home);
    if path.starts_with(&state) || path.starts_with(nanosb_home) {
        return refuse(format!(
            "A volume can't use a folder inside Nanosandbox's own state ({}); choose another folder.",
            nanosb_home.display()
        ));
    }
    Ok(path.to_string_lossy().into_owned())
}

/// Create a dir-backed volume `name`: managed (the registry owns its data
/// dir) or backed by an existing host folder `dir` (`VolumeSpec.dir`; the
/// runtime leaves that folder in place on remove). `quota_bytes` is passed
/// through; this build's registry defers quotas.
pub fn create(
    client: &SandboxClient,
    capabilities: &[String],
    name: &str,
    quota_bytes: Option<u64>,
    dir: Option<&str>,
) -> Result<VolumeRow, ApiError> {
    require_host_volumes(capabilities)?;
    check_name(name)?;
    let home = crate::fsio::home_var().map(PathBuf::from);
    let dir = dir
        .map(|d| check_external_dir(d, &nanosb_host::supervisor::nanosb_home(), home.as_deref()))
        .transpose()?;
    let info = client
        .volume_create(VolumeSpec {
            name: name.to_string(),
            dir,
            disk_image: None,
            fstype: None,
            quota_bytes,
            managed: false,
        })
        .map_err(volume_error)?;
    Ok(row(info, &[], &[]))
}

/// The capability of a helper that has shared volumes.
pub const SHARED_VOLUMES_CAP: &str = "shared_volumes";

/// Why the actions of shared volumes fail on a helper from before them.
pub const NO_SHARED_VOLUMES: &str = "The running runtime helper is older than this app and has no shared volumes. Restart the runtime helper to update it.";

fn require_shared_volumes(capabilities: &[String]) -> Result<(), ApiError> {
    require_host_volumes(capabilities)?;
    if capabilities.iter().any(|c| c == SHARED_VOLUMES_CAP) {
        Ok(())
    } else {
        Err(ApiError::new(ApiErrorCode::Unsupported, NO_SHARED_VOLUMES))
    }
}

/// The name of a new volume, as the Name field takes it.
fn check_name(name: &str) -> Result<(), ApiError> {
    if name.is_empty() {
        return Err(ApiError::new(
            ApiErrorCode::Conflict,
            "Name: Type a volume name",
        ));
    }
    crate::validation::field_error("Name", crate::validation::name(name))
}

/// Create the shared volume `name` with a disk of `size_gb`.
pub fn create_shared(
    client: &SandboxClient,
    capabilities: &[String],
    name: &str,
    size_gb: u32,
) -> Result<(), ApiError> {
    require_shared_volumes(capabilities)?;
    check_name(name)?;
    crate::validation::field_error("Size", crate::validation::volume_size_gb(size_gb))?;
    client.volume_create(VolumeSpec {
        name: name.to_string(),
        dir: None,
        disk_image: None,
        fstype: None,
        quota_bytes: Some(u64::from(size_gb) << 30),
        managed: true,
    })?;
    Ok(())
}

/// Save a version of the shared volume `name`, which stays until the volume goes.
pub fn save(
    client: &SandboxClient,
    capabilities: &[String],
    name: &str,
) -> Result<VolumeVersion, ApiError> {
    require_shared_volumes(capabilities)?;
    Ok(client.volume_checkpoint(name)?.into())
}

/// The saved versions of the shared volume `name`, newest first.
pub fn versions(
    client: &SandboxClient,
    capabilities: &[String],
    name: &str,
) -> Result<Vec<VolumeVersion>, ApiError> {
    require_shared_volumes(capabilities)?;
    let saved = client.volume_checkpoints(name)?;
    Ok(saved.into_iter().map(Into::into).collect())
}

/// Go back to `version`. The runtime saves the present content first, and refuses while
/// a sandbox writes to the volume (`Conflict`).
pub fn restore(
    client: &SandboxClient,
    capabilities: &[String],
    name: &str,
    version: &str,
) -> Result<(), ApiError> {
    require_shared_volumes(capabilities)?;
    client.volume_restore(name, version)?;
    Ok(())
}

/// Make the shared volume `new_name` with the present content of `name`.
pub fn copy(
    client: &SandboxClient,
    capabilities: &[String],
    name: &str,
    new_name: &str,
) -> Result<(), ApiError> {
    require_shared_volumes(capabilities)?;
    check_name(new_name)?;
    client.volume_copy(name, new_name)?;
    Ok(())
}

/// Remove volume `name` (an external backing dir is left alone by the
/// runtime). A volume a running sandbox mounts is refused with `Conflict`.
pub fn remove(client: &SandboxClient, capabilities: &[String], name: &str) -> Result<(), ApiError> {
    require_host_volumes(capabilities)?;
    client.volume_remove(name).map_err(volume_error)?;
    Ok(())
}

/// The host directory (or image file) backing `name`.
pub fn host_path(
    client: &SandboxClient,
    capabilities: &[String],
    name: &str,
) -> Result<PathBuf, ApiError> {
    require_host_volumes(capabilities)?;
    client.volume_fs(name).map_err(volume_error)
}

#[tauri::command]
pub async fn volume_list(app: AppHandle) -> Result<Vec<VolumeRow>, ApiError> {
    blocking(move || {
        let (client, status) = connect(&app)?;
        list(
            &client,
            &status.capabilities,
            &nanosb_host::supervisor::sandboxes_root(),
        )
    })
    .await
}

#[tauri::command]
pub async fn volume_create(
    app: AppHandle,
    name: String,
    quota_bytes: Option<u64>,
    dir: Option<String>,
) -> Result<VolumeRow, ApiError> {
    blocking(move || {
        let (client, status) = connect(&app)?;
        create(
            &client,
            &status.capabilities,
            &name,
            quota_bytes,
            dir.as_deref(),
        )
    })
    .await
}

#[tauri::command]
pub async fn volume_remove(app: AppHandle, name: String) -> Result<(), ApiError> {
    blocking(move || {
        let (client, status) = connect(&app)?;
        remove(&client, &status.capabilities, &name)
    })
    .await
}

#[tauri::command]
pub async fn volume_create_shared(
    app: AppHandle,
    name: String,
    size_gb: u32,
) -> Result<(), ApiError> {
    with_helper(app, move |c, caps| create_shared(c, caps, &name, size_gb)).await
}

#[tauri::command]
pub async fn volume_save(app: AppHandle, name: String) -> Result<VolumeVersion, ApiError> {
    with_helper(app, move |c, caps| save(c, caps, &name)).await
}

#[tauri::command]
pub async fn volume_versions(app: AppHandle, name: String) -> Result<Vec<VolumeVersion>, ApiError> {
    with_helper(app, move |c, caps| versions(c, caps, &name)).await
}

#[tauri::command]
pub async fn volume_restore(app: AppHandle, name: String, version: String) -> Result<(), ApiError> {
    with_helper(app, move |c, caps| restore(c, caps, &name, &version)).await
}

#[tauri::command]
pub async fn volume_copy(app: AppHandle, name: String, new_name: String) -> Result<(), ApiError> {
    with_helper(app, move |c, caps| copy(c, caps, &name, &new_name)).await
}

/// Run `f` with the helper and its capabilities.
async fn with_helper<T: Send + 'static>(
    app: AppHandle,
    f: impl FnOnce(&SandboxClient, &[String]) -> Result<T, ApiError> + Send + 'static,
) -> Result<T, ApiError> {
    blocking(move || {
        let (client, status) = connect(&app)?;
        f(&client, &status.capabilities)
    })
    .await
}

/// Show the volume's backing directory in Finder / the file manager.
#[tauri::command]
pub async fn volume_browse(app: AppHandle, name: String) -> Result<(), ApiError> {
    blocking(move || {
        let (client, status) = connect(&app)?;
        let path = host_path(&client, &status.capabilities, &name)?;
        app.opener()
            .reveal_item_in_dir(&path)
            .map_err(|e| ApiError::internal(format!("reveal {}: {e}", path.display())))
    })
    .await
}

#[cfg(test)]
mod tests {
    use nanosb_client::protocol::{ErrorCode, ProtocolError, Response, SandboxList};
    use nanosb_client::testserver::FakeHelper;

    use super::*;

    fn caps() -> Vec<String> {
        vec!["lifecycle".into(), "volumes".into(), "host_volumes".into()]
    }

    #[test]
    fn host_volumes_cap_matches_the_protocol() {
        assert_eq!(
            HOST_VOLUMES_CAP,
            nanosb_protocol::Capability::HostVolumes.as_str()
        );
    }

    /// A helper from before `host_volumes`: every volume command says so,
    /// and nothing reaches the runtime.
    #[test]
    fn an_older_helper_gets_a_clear_message() {
        let root = tempfile::tempdir().unwrap();
        let h = FakeHelper::start();
        let client = SandboxClient::connect(h.path()).unwrap();
        let old = vec!["lifecycle".to_string(), "volumes".to_string()];
        let errs = [
            list(&client, &old, root.path()).map(drop).unwrap_err(),
            create(&client, &old, "v", None, None)
                .map(drop)
                .unwrap_err(),
            remove(&client, &old, "v").unwrap_err(),
            host_path(&client, &old, "v").map(drop).unwrap_err(),
        ];
        for err in errs {
            assert_eq!(err.code, ApiErrorCode::Conflict, "{err:?}");
            assert_eq!(err.message, OLD_HELPER);
        }
        assert!(h.requests().is_empty(), "{:?}", h.requests());
    }

    /// Fallback: an old helper that still answers name-less verbs with its
    /// "sandbox name is required" error, `internal` or `bad_request`.
    #[test]
    fn the_legacy_name_required_error_maps_to_the_same_message() {
        let root = tempfile::tempdir().unwrap();
        let h = FakeHelper::start();
        let text = "sandbox name is required for this verb";
        h.push_response(&Response::Error(ProtocolError::internal(text)));
        h.push_response(&Response::Error(ProtocolError::bad_request(text)));
        let client = SandboxClient::connect(h.path()).unwrap();
        let err = list(&client, &caps(), root.path()).unwrap_err();
        assert_eq!(
            (err.code, err.message.as_str()),
            (ApiErrorCode::Conflict, OLD_HELPER)
        );
        let err = remove(&client, &caps(), "v").unwrap_err();
        assert_eq!(
            (err.code, err.message.as_str()),
            (ApiErrorCode::Conflict, OLD_HELPER)
        );
    }

    fn info(name: &str, state: SandboxState) -> SandboxInfo {
        SandboxInfo {
            name: name.into(),
            state,
            image: "img".into(),
            pid: None,
            exit_code: None,
            started_at: None,
            config_hash: None,
            detached: false,
            ephemeral: false,
            labels: Default::default(),
            paused: false,
            snapshotting: false,
            held: false,
        }
    }

    fn vol(name: &str, dir: Option<&str>, image: Option<&str>) -> VolumeInfo {
        VolumeInfo {
            name: name.into(),
            dir: dir.map(str::to_string),
            disk_image: image.map(str::to_string),
            fstype: image.map(|_| "ext4".to_string()),
            quota_bytes: image.map(|_| 10 << 30),
            used_bytes: 12,
            managed: false,
            home_of: None,
        }
    }

    /// The helper's frames for this test, decoded.
    fn sent(h: &FakeHelper) -> Vec<serde_json::Value> {
        h.requests()
            .iter()
            .map(|r| serde_json::from_str(r).unwrap())
            .collect()
    }

    #[test]
    fn list_is_host_level_and_finds_mounts() {
        let root = tempfile::tempdir().unwrap();
        let cfg = root.path().join("pg-test");
        std::fs::create_dir_all(&cfg).unwrap();
        std::fs::write(
            cfg.join("config.json"),
            r#"{"mounts":[{"host_path":"/v/pg.img","container_path":"/var/lib/postgresql"}]}"#,
        )
        .unwrap();
        let h = FakeHelper::start();
        h.push_response(&Response::Volumes {
            volumes: vec![
                vol("pg-data", None, Some("/v/pg.img")),
                vol("scratch", Some("/v/scratch"), None),
            ],
        });
        h.push_response(&Response::List(SandboxList {
            sandboxes: vec![info("pg-test", SandboxState::Stopped)],
            next_cursor: None,
        }));
        let client = SandboxClient::connect(h.path()).unwrap();
        let got = list(&client, &caps(), root.path()).unwrap();
        assert_eq!(got[0].backing, "disk-image · ext4");
        assert_eq!(got[0].mounted_in, vec!["pg-test:/var/lib/postgresql"]);
        assert_eq!(got[1].backing, "dir");
        assert!(got[1].mounted_in.is_empty());
        let reqs = sent(&h);
        assert_eq!(reqs[0]["type"], "volume_list");
        assert!(reqs[0].get("name").is_none(), "{reqs:?}");
    }

    /// No sandbox runs (none exists at all): list, create, remove and browse
    /// still reach the helper, with no sandbox name.
    #[test]
    fn volumes_work_with_no_running_sandbox() {
        let root = tempfile::tempdir().unwrap();
        let h = FakeHelper::start();
        h.push_response(&Response::Volumes { volumes: vec![] });
        h.push_response(&Response::List(SandboxList {
            sandboxes: vec![],
            next_cursor: None,
        }));
        h.push_response(&Response::Volume(vol("scratch", Some("/v/scratch"), None)));
        h.push_response(&Response::Volume(vol("scratch", Some("/v/scratch"), None)));
        h.push_response(&Response::Ok {
            version: "1".into(),
        });
        let client = SandboxClient::connect(h.path()).unwrap();
        assert!(list(&client, &caps(), root.path()).unwrap().is_empty());
        let row = create(&client, &caps(), "scratch", None, None).unwrap();
        assert_eq!(row.host_path.as_deref(), Some("/v/scratch"));
        assert_eq!(
            host_path(&client, &caps(), "scratch").unwrap(),
            PathBuf::from("/v/scratch")
        );
        remove(&client, &caps(), "scratch").unwrap();
        let types: Vec<String> = sent(&h)
            .iter()
            .filter(|r| r["type"] != "list")
            .inspect(|r| assert!(r.get("name").is_none(), "{r}"))
            .map(|r| r["type"].as_str().unwrap().to_string())
            .collect();
        assert_eq!(
            types,
            [
                "volume_list",
                "volume_create",
                "volume_get",
                "volume_remove"
            ]
        );
    }

    /// "Existing folder": the chosen host folder goes out as `VolumeSpec.dir`;
    /// a managed volume sends none.
    #[test]
    fn create_sends_the_existing_folder_as_the_spec_dir() {
        // An absolute path on this platform.
        let data = if cfg!(windows) {
            r"C:\Users\me\data"
        } else {
            "/Users/me/data"
        };
        let h = FakeHelper::start();
        h.push_response(&Response::Volume(vol("ext", Some(data), None)));
        let client = SandboxClient::connect(h.path()).unwrap();
        let row = create(&client, &caps(), "ext", None, Some(data)).unwrap();
        assert_eq!(row.host_path.as_deref(), Some(data));
        let reqs = sent(&h);
        assert_eq!(reqs[0]["type"], "volume_create");
        assert_eq!(reqs[0]["volume"]["dir"], data, "{reqs:?}");
    }

    /// The Name field's rule (validation.rs), before anything reaches the runtime.
    #[test]
    fn create_rejects_a_name_the_field_refuses() {
        let h = FakeHelper::start();
        let client = SandboxClient::connect(h.path()).unwrap();
        for (name, why) in [
            ("..", "Name: Can't be . or .."),
            ("a/b", "Name: Letters, digits, . _ - only"),
            ("-x", "Name: Start with a letter or digit"),
            ("", "Name: Type a volume name"),
        ] {
            let err = create(&client, &caps(), name, None, None).unwrap_err();
            assert_eq!(
                (err.code, err.message.as_str()),
                (ApiErrorCode::Conflict, why)
            );
        }
        assert!(sent(&h).is_empty(), "invalid names never reach the runtime");
    }

    #[test]
    fn an_external_folder_must_be_absolute_and_outside_the_state() {
        let tmp = tempfile::tempdir().unwrap();
        let root = nanosb_platform::path::simplify(&tmp.path().canonicalize().unwrap());
        let state = root.join("nsb");
        let home = root.join("home");
        std::fs::create_dir_all(state.join("volumes")).unwrap();
        std::fs::create_dir_all(home.join("data")).unwrap();
        std::fs::write(home.join("file.txt"), "x").unwrap();
        // This platform's filesystem root.
        let fs_root = if cfg!(windows) { r"C:\" } else { "/" };
        let check = |d: &str| check_external_dir(d, &state, Some(&home));
        let s = |p: &Path| p.to_string_lossy().into_owned();

        for bad in [
            "relative/dir".to_string(),
            "/".to_string(),
            s(&home),
            s(&home.join("file.txt")),
            s(&state),
            s(&state.join("volumes/x")),
            // `..` resolves into the state once canonicalised.
            s(&home.join("../nsb/volumes")),
            // A folder that does not exist yet can't hide `..` either.
            s(&home.join("../nsb/not-yet")),
        ] {
            let err = check(&bad).unwrap_err();
            assert_eq!(err.code, ApiErrorCode::Conflict, "{bad}: {err:?}");
        }
        assert!(check(fs_root).unwrap_err().message.contains("root"));
        assert!(check(&s(&home)).unwrap_err().message.contains("home"));
        assert!(check(&s(&state.join("x")))
            .unwrap_err()
            .message
            .contains("own state"));

        assert_eq!(
            check(&s(&home.join("data"))).unwrap(),
            s(&home.join("data"))
        );
        // A folder that does not exist yet is sent as given (the runtime creates it).
        assert_eq!(check(&s(&home.join("new"))).unwrap(), s(&home.join("new")));
    }

    #[cfg(unix)]
    #[test]
    fn a_new_folder_under_a_symlinked_parent_resolves_its_parent() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        let state = root.join("nsb");
        let home = root.join("home");
        std::fs::create_dir_all(state.join("volumes")).unwrap();
        std::fs::create_dir_all(home.join("real")).unwrap();
        std::os::unix::fs::symlink(&state, home.join("into-state")).unwrap();
        std::os::unix::fs::symlink(&home, root.join("home-link")).unwrap();
        std::os::unix::fs::symlink(home.join("real"), home.join("real-link")).unwrap();
        let check = |p: &Path| check_external_dir(&p.to_string_lossy(), &state, Some(&home));

        // Through a symlink into the state, one or more levels deep.
        let err = check(&home.join("into-state/new")).unwrap_err();
        assert!(err.message.contains("own state"), "{err:?}");
        assert!(check(&home.join("into-state/a/b")).is_err());
        // The parent is a link to home: a new folder in it is fine, sent resolved.
        assert_eq!(
            check(&root.join("home-link/new")).unwrap(),
            home.join("new").to_string_lossy()
        );
        assert_eq!(
            check(&home.join("real-link/x/y")).unwrap(),
            home.join("real/x/y").to_string_lossy()
        );
    }

    fn shared_caps() -> Vec<String> {
        [caps(), vec!["shared_volumes".into()]].concat()
    }

    fn shared(name: &str, home_of: Option<&str>) -> VolumeInfo {
        VolumeInfo {
            managed: true,
            home_of: home_of.map(str::to_string),
            ..vol(name, None, Some(&format!("/v/{name}/disk.raw")))
        }
    }

    fn version(id: &str, at: u64, reason: CheckpointReason) -> VolumeCheckpointInfo {
        VolumeCheckpointInfo {
            id: id.into(),
            volume: "shop".into(),
            created_at_ms: at,
            reason,
            disk_bytes: 16 << 30,
            notice: None,
        }
    }

    /// A shared volume says whose home it is, who writes to it and when it was saved.
    /// One that only reads has a disk of its own, so its host path tells nothing.
    #[test]
    fn list_says_who_writes_to_a_shared_volume_and_when_it_was_saved() {
        let root = tempfile::tempdir().unwrap();
        for (name, config) in [
            (
                "web",
                r#"{"mounts":[{"host_path":"/v/shop/disk.raw","container_path":"/home/developer","volume":"shop"}]}"#,
            ),
            (
                "reader",
                r#"{"mounts":[{"host_path":"/s/reader/copy.raw","container_path":"/data","readonly":true,"volume":"shop"}]}"#,
            ),
            (
                "old",
                r#"{"mounts":[{"host_path":"/v/docs/disk.raw","container_path":"/docs","volume":"docs"}]}"#,
            ),
        ] {
            std::fs::create_dir_all(root.path().join(name)).unwrap();
            std::fs::write(root.path().join(name).join("config.json"), config).unwrap();
        }
        let h = FakeHelper::start();
        h.push_response(&Response::Volumes {
            volumes: vec![
                shared("docs", None),
                shared("gone", None),
                shared("shop", Some("/code/shop")),
                vol("scratch", Some("/v/scratch"), None),
            ],
        });
        h.push_response(&Response::List(SandboxList {
            sandboxes: vec![
                info("reader", SandboxState::Running),
                info("web", SandboxState::Running),
                info("old", SandboxState::Stopped),
            ],
            next_cursor: None,
        }));
        h.push_response(&Response::Error(ProtocolError::io("disk error")));
        h.push_response(&Response::Error(ProtocolError::not_found("gone")));
        h.push_response(&Response::VolumeCheckpoints {
            checkpoints: vec![
                version("c2", 9, CheckpointReason::Stop),
                version("c1", 5, CheckpointReason::Manual),
            ],
        });
        let client = SandboxClient::connect(h.path()).unwrap();
        let got = list(&client, &shared_caps(), root.path()).unwrap();
        let names: Vec<&str> = got.iter().map(|r| r.name.as_str()).collect();
        assert_eq!(names, ["docs", "shop", "scratch"]);

        let docs = &got[0];
        assert_eq!((docs.written_by.as_ref(), docs.saved_at_ms), (None, None));
        assert_eq!(docs.mounted_in, ["old:/docs"]);
        assert!(docs.versions_error.as_ref().unwrap().contains("disk error"));

        let shop = &got[1];
        assert_eq!(shop.kind, VolumeKind::Shared);
        assert_eq!(shop.home_of.as_deref(), Some("/code/shop"));
        assert_eq!(shop.written_by.as_deref(), Some("web"));
        assert_eq!(shop.mounted_in, ["reader:/data", "web:/home/developer"]);
        assert_eq!(shop.saved_at_ms, Some(9));

        assert_eq!(got[2].kind, VolumeKind::Folder);
    }

    #[test]
    fn shared_volume_actions_use_the_verbs_of_the_protocol() {
        let h = FakeHelper::start();
        h.push_response(&Response::Volume(shared("shop", None)));
        h.push_response(&Response::VolumeCheckpoint(version(
            "c1",
            5,
            CheckpointReason::Manual,
        )));
        h.push_response(&Response::VolumeCheckpoints {
            checkpoints: vec![version("c1", 5, CheckpointReason::Stop)],
        });
        h.push_response(&Response::Volume(shared("shop", None)));
        h.push_response(&Response::Volume(shared("shop-copy", None)));
        let c = SandboxClient::connect(h.path()).unwrap();
        let caps = shared_caps();
        create_shared(&c, &caps, "shop", 16).unwrap();
        assert!(save(&c, &caps, "shop").unwrap().kept);
        assert!(!versions(&c, &caps, "shop").unwrap()[0].kept);
        restore(&c, &caps, "shop", "c1").unwrap();
        copy(&c, &caps, "shop", "shop-copy").unwrap();
        let sent = sent(&h);
        let types: Vec<&str> = sent.iter().map(|r| r["type"].as_str().unwrap()).collect();
        assert_eq!(
            types,
            [
                "volume_create",
                "volume_checkpoint",
                "volume_checkpoints",
                "volume_restore",
                "volume_copy"
            ]
        );
        assert_eq!(sent[0]["volume"]["managed"], true);
        assert_eq!(sent[0]["volume"]["quota_bytes"], 16u64 << 30);
        assert_eq!(sent[3]["checkpoint"], "c1");
        assert_eq!(sent[4]["new_name"], "shop-copy");

        let bad = copy(&c, &caps, "shop", "a b").unwrap_err();
        assert!(bad.message.starts_with("Name: "), "{bad:?}");
        let bad = create_shared(&c, &caps, "big", 1025).unwrap_err();
        assert_eq!(bad.message, "Size: Use a value from 1 to 1,024");
    }

    /// The page still lists the volumes of such a helper, and says what is missing.
    #[test]
    fn a_helper_without_shared_volumes_is_not_asked() {
        assert_eq!(
            SHARED_VOLUMES_CAP,
            nanosb_protocol::Capability::SharedVolumes.as_str()
        );
        let h = FakeHelper::start();
        let c = SandboxClient::connect(h.path()).unwrap();
        for e in [
            create_shared(&c, &caps(), "v", 1).unwrap_err(),
            save(&c, &caps(), "v").map(drop).unwrap_err(),
            versions(&c, &caps(), "v").map(drop).unwrap_err(),
            restore(&c, &caps(), "v", "c1").unwrap_err(),
            copy(&c, &caps(), "v", "w").unwrap_err(),
        ] {
            assert_eq!(e.code, ApiErrorCode::Unsupported);
            assert_eq!(e.message, NO_SHARED_VOLUMES);
        }
        assert!(h.requests().is_empty());
    }

    #[test]
    fn removing_a_mounted_volume_is_a_conflict() {
        let h = FakeHelper::start();
        h.push_response(&Response::Error(ProtocolError::new(
            ErrorCode::InvalidState,
            "volume 'pg-data' is mounted by running sandbox(es): pg-test; stop them first",
        )));
        let client = SandboxClient::connect(h.path()).unwrap();
        let err = remove(&client, &caps(), "pg-data").unwrap_err();
        assert_eq!(err.code, ApiErrorCode::Conflict);
        assert!(err.message.contains("pg-test"), "{}", err.message);
    }
}
