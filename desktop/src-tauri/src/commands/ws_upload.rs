//! The Workspace side drawer's Upload…: host files into the focused pane's
//! sandbox at [`UPLOAD_DIR`], the folder the TUI's `/upload` uses. Same plan,
//! size limit and symlink rules as the Files tab ([`super::fs`]); the folder
//! is created first, and a failure to create it aborts the upload.

use std::path::PathBuf;

use nanosb_client::Sandbox;
use tauri::AppHandle;

use super::fs::{plan_upload, spawn_upload, UploadHandle, UploadPlan, UPLOAD_CAP};
use super::sandboxes::{blocking, connect, refuse_paused, require_cap};
use crate::error::ApiError;

/// Where Workspace uploads land in the guest. Mirrors the TUI's
/// `src/tui/upload.rs` `UPLOAD_DIR` (the desktop does not link the CLI
/// crate; a test keeps the two equal).
pub const UPLOAD_DIR: &str = "/home/developer/.uploads";

/// Check `host_paths` (nothing is sent when they are refused), then create
/// [`UPLOAD_DIR`] in `sb`. Returns the plan to copy; any error — including
/// the folder not being creatable — stops the upload before a write.
pub fn prepare(sb: &Sandbox, host_paths: &[PathBuf]) -> Result<UploadPlan, ApiError> {
    let plan = plan_upload(host_paths, UPLOAD_DIR)?;
    // The folder is the pane's agent's, also in a Docker sandbox.
    let sb = sb.clone().files_as_workload_user();
    sb.fs_mkdir(UPLOAD_DIR, true).map_err(|e| {
        let e = ApiError::from(e);
        ApiError::new(e.code, format!("cannot create {UPLOAD_DIR}: {}", e.message))
    })?;
    Ok(plan)
}

/// Upload host files into `sandbox`'s [`UPLOAD_DIR`] (created first), with
/// progress on `app://upload` like `fs_upload`.
#[tauri::command]
pub async fn fs_upload_workspace(
    app: AppHandle,
    sandbox: String,
    host_paths: Vec<String>,
) -> Result<UploadHandle, ApiError> {
    blocking(move || {
        let (client, status) = connect(&app)?;
        require_cap(&status.capabilities, "fs")?;
        // A helper without the relay fix hangs every upload (0.3.0).
        require_cap(&status.capabilities, UPLOAD_CAP)?;
        refuse_paused(&client, &sandbox, "upload into it")?;
        let paths: Vec<PathBuf> = host_paths.into_iter().map(PathBuf::from).collect();
        let plan = prepare(&client.sandbox(sandbox.clone()), &paths)?;
        spawn_upload(&app, client, sandbox, plan)
    })
    .await
}

#[cfg(test)]
mod tests {
    use nanosb_client::testserver::FakeHelper;
    use nanosb_client::SandboxClient;

    use super::super::fs::run_upload;
    use super::*;

    #[test]
    fn upload_dir_matches_the_tui() {
        let tui = include_str!("../../../../src/tui/upload.rs");
        assert!(
            tui.contains(&format!("pub const UPLOAD_DIR: &str = \"{UPLOAD_DIR}\";")),
            "src/tui/upload.rs UPLOAD_DIR differs from the desktop's {UPLOAD_DIR}"
        );
    }

    #[test]
    fn workspace_upload_creates_uploads_dir_first() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("notes.md");
        std::fs::write(&file, "hi").unwrap();

        // mkdir first, then the write.
        let h = FakeHelper::start();
        for _ in 0..3 {
            h.push_script(r#"{"type":"ok","version":"1"}"#); // mkdir, stream open, eof chunk
        }
        let client = SandboxClient::connect(h.path()).unwrap();
        let sb = client.sandbox("box");
        let plan = prepare(&sb, std::slice::from_ref(&file)).unwrap();
        assert_eq!(plan.files[0].guest, "/home/developer/.uploads/notes.md");
        run_upload(&sb, &plan, &mut |_, _| {}).unwrap();
        let reqs = h.requests();
        assert!(reqs[0].contains(r#""type":"fs_mkdir""#), "{reqs:?}");
        assert!(
            reqs[0].contains(r#""path":"/home/developer/.uploads""#),
            "{reqs:?}"
        );
        assert!(reqs[0].contains(r#""recursive":true"#), "{reqs:?}");
        for r in &reqs[..2] {
            assert!(r.contains(r#""workload_user":true"#), "{reqs:?}");
        }
        assert!(
            reqs[1].contains("/home/developer/.uploads/notes.md"),
            "{reqs:?}"
        );

        // A failed mkdir aborts with the reason; nothing is written.
        let h = FakeHelper::start();
        h.push_script(r#"{"type":"error","code":"io","message":"permission denied"}"#);
        let client = SandboxClient::connect(h.path()).unwrap();
        let err = prepare(&client.sandbox("box"), &[file]).unwrap_err();
        assert!(
            err.message
                .contains("cannot create /home/developer/.uploads"),
            "{err:?}"
        );
        assert!(err.message.contains("permission denied"), "{err:?}");
        assert_eq!(h.requests().len(), 1, "only the mkdir: {:?}", h.requests());

        // Refused host paths never reach the runtime (no mkdir either).
        let h = FakeHelper::start();
        let client = SandboxClient::connect(h.path()).unwrap();
        assert!(prepare(&client.sandbox("box"), &[dir.path().join("gone")]).is_err());
        assert!(h.requests().is_empty());
    }
}
