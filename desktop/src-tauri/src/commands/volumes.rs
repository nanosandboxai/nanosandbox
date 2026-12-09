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
use crate::error::ApiError;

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
    require_cap(capabilities, "volumes")?;
    let volumes = client.volume_list()?;
    let names: Vec<String> = client.list(true)?.into_iter().map(|i| i.name).collect();
    Ok(rows(volumes, &read_mounts(sandboxes_root, &names)))
}

/// Create a dir-backed volume `name` (optionally with a quota).
pub fn create(
    client: &SandboxClient,
    capabilities: &[String],
    name: &str,
    quota_bytes: Option<u64>,
) -> Result<VolumeRow, ApiError> {
    require_cap(capabilities, "volumes")?;
    let info = client.volume_create(VolumeSpec {
        name: name.to_string(),
        dir: None,
        disk_image: None,
        fstype: None,
        quota_bytes,
    })?;
    Ok(rows(vec![info], &[]).remove(0))
}

/// Remove volume `name` (an external backing dir is left alone by the
/// runtime). A volume a running sandbox mounts is refused with `Conflict`.
pub fn remove(client: &SandboxClient, capabilities: &[String], name: &str) -> Result<(), ApiError> {
    require_cap(capabilities, "volumes")?;
    client.volume_remove(name)?;
    Ok(())
}

/// The host directory (or image file) backing `name`.
pub fn host_path(
    client: &SandboxClient,
    capabilities: &[String],
    name: &str,
) -> Result<PathBuf, ApiError> {
    require_cap(capabilities, "volumes")?;
    Ok(client.volume_fs(name)?)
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
) -> Result<VolumeRow, ApiError> {
    blocking(move || {
        let (client, status) = connect(&app)?;
        create(&client, &status.capabilities, &name, quota_bytes)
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
    use crate::error::ApiErrorCode;

    fn caps() -> Vec<String> {
        vec!["lifecycle".into(), "volumes".into()]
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
        let row = create(&client, &caps(), "scratch", None).unwrap();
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
