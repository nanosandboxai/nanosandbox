//! Volumes view (sketch screen 5, lower half): list, create, remove, browse.
//!
//! The runtime's volume registry is global (`$NANOSB_HOME/volumes`) and the
//! helper serves the host-level volume verbs itself (no sandbox name), so
//! none of this needs a running sandbox. The helper refuses to remove a
//! volume a running sandbox mounts (`invalid_state` → [`ApiErrorCode::Conflict`]).
//! "Mounted in" comes from each sandbox's `config.json` mounts
//! ([`nanosb_host::mounts::read_mounts`]).

use std::path::{Path, PathBuf};

use nanosb_client::protocol::{VolumeInfo, VolumeSpec};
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

/// One volume row.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct VolumeRow {
    pub name: String,
    /// `dir` or `disk-image · <fstype>`.
    pub backing: String,
    /// The backing host directory or image file.
    pub host_path: Option<String>,
    #[ts(type = "number")]
    pub used_bytes: u64,
    #[ts(type = "number | null")]
    pub quota_bytes: Option<u64>,
    /// `sandbox:/guest/path` for every sandbox that mounts it.
    pub mounted_in: Vec<String>,
}

/// `dir`, or `disk-image · ext4`.
pub fn backing(v: &VolumeInfo) -> String {
    match (&v.disk_image, &v.fstype) {
        (Some(_), Some(fs)) => format!("disk-image · {fs}"),
        (Some(_), None) => "disk-image".to_string(),
        (None, _) => "dir".to_string(),
    }
}

/// Rows for `volumes`, with the sandboxes mounting each.
pub fn rows(volumes: Vec<VolumeInfo>, mounts: &[SandboxMount]) -> Vec<VolumeRow> {
    volumes
        .into_iter()
        .map(|v| {
            let host_path = v.disk_image.clone().or_else(|| v.dir.clone());
            let mounted_in = mounts
                .iter()
                .filter(|m| host_path.as_deref() == Some(m.host_path.as_str()))
                .map(|m| format!("{}:{}", m.sandbox, m.guest_path))
                .collect();
            VolumeRow {
                backing: backing(&v),
                name: v.name,
                host_path,
                used_bytes: v.used_bytes,
                quota_bytes: v.quota_bytes,
                mounted_in,
            }
        })
        .collect()
}

/// Every volume in the host registry, with the sandboxes mounting each.
pub fn list(
    client: &SandboxClient,
    capabilities: &[String],
    sandboxes_root: &Path,
) -> Result<Vec<VolumeRow>, ApiError> {
    require_host_volumes(capabilities)?;
    let volumes = client.volume_list().map_err(volume_error)?;
    let names: Vec<String> = client.list(true)?.into_iter().map(|i| i.name).collect();
    Ok(rows(volumes, &read_mounts(sandboxes_root, &names)))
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
    if name.is_empty() {
        return Err(ApiError::new(
            ApiErrorCode::Conflict,
            "Name: Type a volume name",
        ));
    }
    crate::validation::field_error("Name", crate::validation::name(name))?;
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
    Ok(rows(vec![info], &[]).remove(0))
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
    use nanosb_client::protocol::{
        ErrorCode, ProtocolError, Response, SandboxInfo, SandboxList, SandboxState,
    };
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
