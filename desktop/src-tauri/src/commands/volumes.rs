//! Volumes view (sketch screen 5, lower half): list, create, remove, browse.
//!
//! The runtime's volume registry is global (`$NANOSB_HOME/volumes`), but the
//! helper serves the volume verbs through a sandbox's supervisor, so they need
//! one running sandbox to go through. "Mounted in" comes from each sandbox's
//! `config.json` mounts.

use std::path::{Path, PathBuf};

use nanosb_client::protocol::{SandboxInfo, SandboxState, VolumeInfo, VolumeSpec};
use nanosb_client::SandboxClient;
use serde::Serialize;
use tauri::AppHandle;
use tauri_plugin_opener::OpenerExt;
use ts_rs::TS;

use super::sandboxes::{blocking, connect, require_cap};
use crate::error::{ApiError, ApiErrorCode};

/// Why the list is empty when no sandbox runs.
pub const NEEDS_RUNNING: &str =
    "Volumes are served through a running sandbox: start one to list or create volumes.";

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

/// A host path some sandbox mounts at `guest_path`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SandboxMount {
    pub sandbox: String,
    pub host_path: String,
    pub guest_path: String,
}

/// The mounts in `<root>/<name>/config.json` for each of `sandboxes`
/// (unreadable configs are skipped).
pub fn read_mounts(root: &Path, sandboxes: &[String]) -> Vec<SandboxMount> {
    let mut out = Vec::new();
    for name in sandboxes {
        let Ok(text) = std::fs::read_to_string(root.join(name).join("config.json")) else {
            continue;
        };
        let Ok(v) = serde_json::from_str::<serde_json::Value>(&text) else {
            eprintln!("nanosb-desktop: unreadable config.json for '{name}'");
            continue;
        };
        for m in v
            .get("mounts")
            .and_then(|m| m.as_array())
            .into_iter()
            .flatten()
        {
            let field = |k: &str| m.get(k).and_then(|x| x.as_str()).map(str::to_string);
            if let (Some(host_path), Some(guest_path)) =
                (field("host_path"), field("container_path"))
            {
                out.push(SandboxMount {
                    sandbox: name.clone(),
                    host_path,
                    guest_path,
                });
            }
        }
    }
    out
}

/// The running sandbox volume verbs go through (first by name).
pub fn via_sandbox(infos: &[SandboxInfo]) -> Result<String, ApiError> {
    let mut running: Vec<&str> = infos
        .iter()
        .filter(|i| i.state == SandboxState::Running)
        .map(|i| i.name.as_str())
        .collect();
    running.sort_unstable();
    running
        .first()
        .map(|n| n.to_string())
        .ok_or_else(|| ApiError::new(ApiErrorCode::Conflict, NEEDS_RUNNING))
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

/// Every volume, through the first running sandbox.
pub fn list(
    client: &SandboxClient,
    capabilities: &[String],
    sandboxes_root: &Path,
) -> Result<Vec<VolumeRow>, ApiError> {
    require_cap(capabilities, "volumes")?;
    let infos = client.list(true)?;
    let via = via_sandbox(&infos)?;
    let volumes = client.sandbox(via).volume_list()?;
    let names: Vec<String> = infos.into_iter().map(|i| i.name).collect();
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
    let via = via_sandbox(&client.list(false)?)?;
    let info = client.sandbox(via).volume_create(VolumeSpec {
        name: name.to_string(),
        dir: None,
        disk_image: None,
        fstype: None,
        quota_bytes,
    })?;
    Ok(rows(vec![info], &[]).remove(0))
}

/// Remove volume `name` (an external backing dir is left alone by the runtime).
pub fn remove(client: &SandboxClient, capabilities: &[String], name: &str) -> Result<(), ApiError> {
    require_cap(capabilities, "volumes")?;
    let via = via_sandbox(&client.list(false)?)?;
    client.sandbox(via).volume_remove(name)?;
    Ok(())
}

/// The host directory (or image file) backing `name`.
pub fn host_path(
    client: &SandboxClient,
    capabilities: &[String],
    name: &str,
) -> Result<PathBuf, ApiError> {
    require_cap(capabilities, "volumes")?;
    let via = via_sandbox(&client.list(false)?)?;
    Ok(client.sandbox(via).volume_fs(name)?)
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
    use nanosb_client::protocol::{Response, SandboxList};
    use nanosb_client::testserver::FakeHelper;

    use super::*;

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

    #[test]
    fn list_goes_through_a_running_sandbox_and_finds_mounts() {
        let root = tempfile::tempdir().unwrap();
        let cfg = root.path().join("pg-test");
        std::fs::create_dir_all(&cfg).unwrap();
        std::fs::write(
            cfg.join("config.json"),
            r#"{"mounts":[{"host_path":"/v/pg.img","container_path":"/var/lib/postgresql"}]}"#,
        )
        .unwrap();
        let h = FakeHelper::start();
        h.push_response(&Response::List(SandboxList {
            sandboxes: vec![
                info("zz", SandboxState::Stopped),
                info("pg-test", SandboxState::Running),
            ],
            next_cursor: None,
        }));
        h.push_response(&Response::Volumes {
            volumes: vec![
                vol("pg-data", None, Some("/v/pg.img")),
                vol("scratch", Some("/v/scratch"), None),
            ],
        });
        let client = SandboxClient::connect(h.path()).unwrap();
        let got = list(&client, &caps(), root.path()).unwrap();
        assert_eq!(got[0].backing, "disk-image · ext4");
        assert_eq!(got[0].mounted_in, vec!["pg-test:/var/lib/postgresql"]);
        assert_eq!(got[1].backing, "dir");
        assert!(got[1].mounted_in.is_empty());
        assert!(
            h.requests()[1].contains(r#""name":"pg-test""#),
            "{:?}",
            h.requests()
        );
    }

    #[test]
    fn without_a_running_sandbox_the_list_says_why() {
        let err = via_sandbox(&[info("a", SandboxState::Stopped)]).unwrap_err();
        assert_eq!(err.code, ApiErrorCode::Conflict);
        assert_eq!(err.message, NEEDS_RUNNING);
    }
}
