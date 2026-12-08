//! Drawer Snapshots tab and the Overview's Snapshot / Fork buttons.
//!
//! The runtime's snapshot store is global; the tab lists the selected
//! sandbox's snapshots. Restore writes a snapshot back over its sandbox's
//! state, so it needs the sandbox stopped; fork materialises a snapshot as a
//! new (stopped) sandbox.

use nanosb_client::protocol::{SandboxState, SnapshotInfo};
use nanosb_client::SandboxClient;
use serde::Serialize;
use tauri::{AppHandle, Manager};
use ts_rs::TS;

use super::sandboxes::{blocking, connect, require_cap};
use crate::error::{ApiError, ApiErrorCode};
use crate::watchers::Watchers;

/// One snapshot, as the tab shows it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct SnapshotRow {
    pub id: String,
    pub sandbox: String,
    pub image: Option<String>,
    #[ts(type = "number")]
    pub created_at_ms: u64,
    pub includes_memory: bool,
}

impl From<SnapshotInfo> for SnapshotRow {
    fn from(s: SnapshotInfo) -> Self {
        Self {
            id: s.id,
            sandbox: s.sandbox,
            image: s.image,
            created_at_ms: s.created_at_ms,
            includes_memory: s.includes_memory,
        }
    }
}

/// `sandbox`'s snapshots, newest first.
pub fn list(
    client: &SandboxClient,
    capabilities: &[String],
    sandbox: &str,
) -> Result<Vec<SnapshotRow>, ApiError> {
    require_cap(capabilities, "snapshots")?;
    let mut rows: Vec<SnapshotRow> = client
        .snapshots()?
        .into_iter()
        .filter(|s| s.sandbox == sandbox)
        .map(SnapshotRow::from)
        .collect();
    rows.sort_by(|a, b| {
        b.created_at_ms
            .cmp(&a.created_at_ms)
            .then_with(|| a.id.cmp(&b.id))
    });
    Ok(rows)
}

/// Snapshot `sandbox` now.
pub fn create(
    client: &SandboxClient,
    capabilities: &[String],
    sandbox: &str,
) -> Result<SnapshotRow, ApiError> {
    require_cap(capabilities, "snapshots")?;
    Ok(client
        .sandbox(sandbox.to_string())
        .snapshot_create(None)?
        .into())
}

/// Write `snapshot` back over `sandbox`. Refused while it runs: its state
/// directory is live.
pub fn restore(
    client: &SandboxClient,
    capabilities: &[String],
    snapshot: &str,
    sandbox: &str,
) -> Result<(), ApiError> {
    require_cap(capabilities, "snapshots")?;
    match client.get(sandbox) {
        Ok(info) if matches!(info.state, SandboxState::Running | SandboxState::Starting) => {
            return Err(ApiError::new(
                ApiErrorCode::Conflict,
                format!("Stop {sandbox} before restoring a snapshot into it"),
            ));
        }
        Ok(_) => {}
        // Restoring a removed sandbox brings it back.
        Err(nanosb_client::Error::Protocol(p))
            if p.code == nanosb_client::protocol::ErrorCode::NotFound => {}
        Err(e) => return Err(e.into()),
    }
    client
        .sandbox(sandbox.to_string())
        .snapshot_restore(snapshot, sandbox)?;
    Ok(())
}

/// The name a fork of `sandbox` gets: `<sandbox>-fork-<4 hex>`.
pub fn fork_name(sandbox: &str, seed: u64) -> String {
    format!("{sandbox}-fork-{:04x}", seed & 0xffff)
}

/// A fork name no existing sandbox (`taken`) uses: [`fork_name`] with
/// `seed`, then with the following seeds. Fails after 64 taken names rather
/// than create over an existing sandbox.
pub fn free_fork_name(
    sandbox: &str,
    seed: u64,
    taken: &std::collections::HashSet<String>,
) -> Result<String, ApiError> {
    (0..64u64)
        .map(|i| fork_name(sandbox, seed.wrapping_add(i)))
        .find(|n| !taken.contains(n))
        .ok_or_else(|| {
            ApiError::new(
                crate::error::ApiErrorCode::Conflict,
                format!("no free fork name for '{sandbox}' (64 tried)"),
            )
        })
}

/// A collision-free fork name for `sandbox`, checked against every sandbox
/// the runtime knows.
fn new_fork_name(client: &SandboxClient, sandbox: &str) -> Result<String, ApiError> {
    let taken = client.list(true)?.into_iter().map(|i| i.name).collect();
    free_fork_name(sandbox, seed()?, &taken)
}

/// Materialise `snapshot` as the new sandbox `name`.
pub fn fork(
    client: &SandboxClient,
    capabilities: &[String],
    snapshot: &str,
    name: &str,
) -> Result<(), ApiError> {
    require_cap(capabilities, "snapshots")?;
    client
        .sandbox(name.to_string())
        .snapshot_fork(snapshot, name)?;
    Ok(())
}

/// Delete `snapshot`.
pub fn remove(
    client: &SandboxClient,
    capabilities: &[String],
    snapshot: &str,
) -> Result<(), ApiError> {
    require_cap(capabilities, "snapshots")?;
    // The verb is not sandbox-scoped; the handle's name is unused.
    client.sandbox(String::new()).snapshot_remove(snapshot)?;
    Ok(())
}

fn seed() -> Result<u64, ApiError> {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| u64::from(d.subsec_nanos()) ^ d.as_secs())
        .map_err(|e| ApiError::internal(format!("the system clock is before 1970: {e}")))
}

#[tauri::command]
pub async fn snapshot_list(app: AppHandle, sandbox: String) -> Result<Vec<SnapshotRow>, ApiError> {
    blocking(move || {
        let (client, status) = connect(&app)?;
        list(&client, &status.capabilities, &sandbox)
    })
    .await
}

#[tauri::command]
pub async fn snapshot_create(app: AppHandle, sandbox: String) -> Result<SnapshotRow, ApiError> {
    blocking(move || {
        let (client, status) = connect(&app)?;
        create(&client, &status.capabilities, &sandbox)
    })
    .await
}

#[tauri::command]
pub async fn snapshot_restore(
    app: AppHandle,
    snapshot: String,
    sandbox: String,
) -> Result<(), ApiError> {
    blocking(move || {
        let (client, status) = connect(&app)?;
        restore(&client, &status.capabilities, &snapshot, &sandbox)?;
        app.state::<Watchers>().nudge();
        Ok(())
    })
    .await
}

/// Fork `snapshot` (of `sandbox`) into a new sandbox; returns its name.
#[tauri::command]
pub async fn snapshot_fork(
    app: AppHandle,
    snapshot: String,
    sandbox: String,
) -> Result<String, ApiError> {
    blocking(move || {
        let (client, status) = connect(&app)?;
        let name = new_fork_name(&client, &sandbox)?;
        fork(&client, &status.capabilities, &snapshot, &name)?;
        app.state::<Watchers>().nudge();
        Ok(name)
    })
    .await
}

/// The Overview's Fork: snapshot `sandbox` now, then fork that snapshot.
#[tauri::command]
pub async fn sandbox_fork(app: AppHandle, sandbox: String) -> Result<String, ApiError> {
    blocking(move || {
        let (client, status) = connect(&app)?;
        let snap = create(&client, &status.capabilities, &sandbox)?;
        let name = new_fork_name(&client, &sandbox)?;
        fork(&client, &status.capabilities, &snap.id, &name)?;
        app.state::<Watchers>().nudge();
        Ok(name)
    })
    .await
}

#[tauri::command]
pub async fn snapshot_remove(app: AppHandle, snapshot: String) -> Result<(), ApiError> {
    blocking(move || {
        let (client, status) = connect(&app)?;
        remove(&client, &status.capabilities, &snapshot)
    })
    .await
}

#[cfg(test)]
mod tests {
    use nanosb_client::protocol::{ProtocolError, Response, SandboxInfo};
    use nanosb_client::testserver::FakeHelper;

    use super::*;

    fn caps() -> Vec<String> {
        vec!["lifecycle".into(), "snapshots".into()]
    }

    fn snap(id: &str, sandbox: &str, at: u64) -> SnapshotInfo {
        SnapshotInfo {
            id: id.into(),
            sandbox: sandbox.into(),
            image: None,
            path: Some("/host/path".into()),
            hash: None,
            created_at_ms: at,
            includes_memory: false,
        }
    }

    fn info(state: SandboxState) -> Response {
        Response::Sandbox(SandboxInfo {
            name: "box".into(),
            state,
            image: "img".into(),
            pid: None,
            exit_code: None,
            started_at: None,
            config_hash: None,
            detached: false,
            ephemeral: false,
            labels: Default::default(),
        })
    }

    #[test]
    fn list_keeps_this_sandboxs_snapshots_newest_first() {
        let h = FakeHelper::start();
        h.push_response(&Response::Snapshots {
            snapshots: vec![
                snap("s1", "box", 1),
                snap("x", "other", 5),
                snap("s2", "box", 9),
            ],
        });
        let client = SandboxClient::connect(h.path()).unwrap();
        let ids: Vec<String> = list(&client, &caps(), "box")
            .unwrap()
            .into_iter()
            .map(|s| s.id)
            .collect();
        assert_eq!(ids, vec!["s2", "s1"]);
    }

    #[test]
    fn restore_needs_the_sandbox_stopped() {
        let h = FakeHelper::start();
        h.push_response(&info(SandboxState::Running));
        h.push_response(&info(SandboxState::Stopped));
        h.push_script(r#"{"type":"ok","version":"1"}"#);
        h.push_response(&Response::Error(ProtocolError::not_found("gone")));
        h.push_script(r#"{"type":"ok","version":"1"}"#);
        let client = SandboxClient::connect(h.path()).unwrap();
        let running = restore(&client, &caps(), "s1", "box").unwrap_err();
        assert_eq!(running.code, ApiErrorCode::Conflict);
        restore(&client, &caps(), "s1", "box").unwrap();
        restore(&client, &caps(), "s1", "box").unwrap();
        let reqs = h.requests();
        assert_eq!(
            reqs.iter()
                .filter(|r| r.contains(r#""type":"snapshot_restore""#))
                .count(),
            2,
            "{reqs:?}"
        );
    }

    #[test]
    fn fork_names_are_derived_from_the_sandbox() {
        assert_eq!(fork_name("box", 0x1_2345), "box-fork-2345");
        assert_eq!(fork_name("box", 7), "box-fork-0007");
    }

    #[test]
    fn fork_names_never_collide_with_existing_sandboxes() {
        let none = std::collections::HashSet::new();
        assert_eq!(free_fork_name("box", 7, &none).unwrap(), "box-fork-0007");
        let taken: std::collections::HashSet<String> =
            ["box-fork-0007".to_string(), "box-fork-0008".to_string()].into();
        assert_eq!(free_fork_name("box", 7, &taken).unwrap(), "box-fork-0009");
        let all: std::collections::HashSet<String> =
            (0..64).map(|i| fork_name("box", 7 + i)).collect();
        assert!(free_fork_name("box", 7, &all).is_err());
        assert!(seed().is_ok());
    }
}
