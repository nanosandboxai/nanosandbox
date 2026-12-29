//! File and image upload to sandbox VMs.
//!
//! Writes uploads host-side into the panel's virtiofs workspace mount, which
//! the guest sees at the guest home (`/home/developer`). Also handles clipboard
//! image reading and pasted file path detection.

use std::path::{Path, PathBuf};

use tokio::sync::mpsc;

use super::event::AppEvent;

/// Maximum file size for uploads (100 MB).
const MAX_UPLOAD_SIZE: u64 = 100 * 1024 * 1024;

/// Remote directory inside the VM where uploads are placed.
pub const UPLOAD_DIR: &str = "/home/developer/.uploads";

/// Encode raw RGBA pixel data to a PNG byte buffer.
pub fn encode_rgba_to_png(width: u32, height: u32, rgba: &[u8]) -> Result<Vec<u8>, String> {
    let mut buf = Vec::new();
    {
        let mut encoder = png::Encoder::new(std::io::Cursor::new(&mut buf), width, height);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder
            .write_header()
            .map_err(|e| format!("PNG header: {}", e))?;
        writer
            .write_image_data(rgba)
            .map_err(|e| format!("PNG data: {}", e))?;
    }
    Ok(buf)
}

/// Read an image from the system clipboard and return it as PNG bytes.
///
/// Returns `(png_bytes, suggested_filename)`.
/// Runs blocking clipboard access — call from `spawn_blocking`.
pub fn read_clipboard_image() -> Result<(Vec<u8>, String), String> {
    let mut clipboard = arboard::Clipboard::new().map_err(|e| format!("Clipboard init: {}", e))?;
    let image = clipboard
        .get_image()
        .map_err(|e| format!("No image in clipboard: {}", e))?;
    let png_bytes = encode_rgba_to_png(
        image.width as u32,
        image.height as u32,
        image.bytes.as_ref(),
    )?;
    let timestamp = chrono::Utc::now().format("%Y%m%d-%H%M%S");
    let filename = format!("clipboard-{}.png", timestamp);
    Ok((png_bytes, filename))
}

/// Read text from the system clipboard.
///
/// Runs blocking clipboard access — call from `spawn_blocking`.
pub fn read_clipboard_text() -> Result<String, String> {
    let mut clipboard = arboard::Clipboard::new().map_err(|e| format!("Clipboard init: {}", e))?;
    clipboard
        .get_text()
        .map_err(|e| format!("No text in clipboard: {}", e))
}

/// Detect host file paths in pasted text.
///
/// Returns paths that actually exist on the host filesystem.
pub fn detect_file_paths(text: &str) -> Vec<PathBuf> {
    text.lines()
        .flat_map(|line| line.split('\t'))
        .map(|s| s.trim().trim_matches('\'').trim_matches('"'))
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .filter(|p| p.is_absolute() && p.exists() && p.is_file())
        .collect()
}

/// Resolve `path` relative to `root`, normalizing `..` components, and reject
/// the result if it escapes outside `root`.
///
/// Unlike `canonicalize`, this works for paths that do not yet exist on disk.
/// Returns `None` when the root cannot be canonicalized or the path escapes.
fn resolve_within_root(root: &Path, path: &Path) -> Option<PathBuf> {
    let root = root.canonicalize().ok()?;
    let joined = root.join(path);
    // Normalize `..` components without requiring the path to exist.
    let mut normalized = PathBuf::new();
    for component in joined.components() {
        match component {
            std::path::Component::ParentDir => {
                normalized.pop();
            }
            other => normalized.push(other.as_os_str()),
        }
    }
    if normalized.starts_with(&root) {
        Some(normalized)
    } else {
        None
    }
}

/// The panel's project: its folder on the host, and where the guest has it.
#[derive(Debug, Clone)]
pub struct MountRoot {
    pub host: PathBuf,
    pub guest: String,
}

/// Map a guest upload path onto the host folder of the project.
///
/// Returns `None` if the guest path is not in the project, or if the resolved
/// host path escapes it.
pub fn host_upload_path(root: &MountRoot, remote_path: &str) -> Option<PathBuf> {
    let rel = Path::new(remote_path).strip_prefix(&root.guest).ok()?;
    resolve_within_root(&root.host, rel)
}

/// Where uploads go: into the project when it is the guest home, as in sandboxes of
/// older versions, else beside it.
fn upload_path(filename: &str) -> String {
    format!("{UPLOAD_DIR}/{filename}")
}

/// Write upload bytes into the panel's virtiofs workspace mount.
///
/// The guest sees the same bytes at `remote_path` because the mount is shared.
/// Returns an error if the resolved path escapes the mount root.
pub async fn fs_upload(
    mount_root: &MountRoot,
    remote_path: &str,
    local_data: &[u8],
) -> Result<u64, String> {
    let host_path = host_upload_path(mount_root, remote_path).ok_or_else(|| {
        "the sandbox does not answer, so the file cannot be put into its home; try again"
            .to_string()
    })?;
    // The clone is agent-writable, so a symlinked parent or destination could
    // redirect the host write outside the mount root. Canonicalize the created
    // parent and reject symlink destinations before writing.
    let root = mount_root
        .host
        .canonicalize()
        .map_err(|e| format!("Canonicalize mount root: {}", e))?;
    if let Some(parent) = host_path.parent() {
        tokio::fs::create_dir_all(parent)
            .await
            .map_err(|e| format!("Create {}: {}", parent.display(), e))?;
        let canon_parent = tokio::fs::canonicalize(parent)
            .await
            .map_err(|e| format!("Canonicalize {}: {}", parent.display(), e))?;
        if !canon_parent.starts_with(&root) {
            return Err(format!(
                "Upload parent escapes mount root: {}",
                canon_parent.display()
            ));
        }
    }
    if let Ok(meta) = tokio::fs::symlink_metadata(&host_path).await {
        if meta.file_type().is_symlink() {
            return Err(format!(
                "Upload destination is a symlink: {}",
                host_path.display()
            ));
        }
    }
    tokio::fs::write(&host_path, local_data)
        .await
        .map_err(|e| format!("Write {}: {}", host_path.display(), e))?;
    Ok(local_data.len() as u64)
}

/// Longest silence tolerated from the guest during an upload before it fails
/// (a wedged agent must not hang the TUI; TTY-5 #293).
const UPLOAD_IO_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(60);

/// Upload bytes to the guest over the exec channel (never a host workspace
/// write). The payload is base64-encoded and piped to `base64 -d` inside the
/// guest, then stdin is closed to signal EOF. Returns the byte count.
pub fn exec_upload(sock: &Path, remote_path: &str, data: &[u8]) -> Result<u64, String> {
    use base64::Engine;

    let client = runtime::exec::ExecClient::new(sock.to_path_buf());
    if !client.is_available() {
        return Err("exec channel unavailable".to_string());
    }
    let dir = Path::new(remote_path)
        .parent()
        .and_then(|p| p.to_str())
        .unwrap_or(UPLOAD_DIR);
    let script = format!("mkdir -p '{dir}' && base64 -d > '{remote_path}'");
    let mut handle = client
        .start(
            "sh",
            &["-c", &script],
            // As the panel's agent, so it can edit what is uploaded.
            runtime::exec::ExecOptions::new().workload_user(true),
        )
        .map_err(|e| format!("exec start: {e}"))?;
    let b64 = base64::engine::general_purpose::STANDARD.encode(data);
    handle
        .write_stdin(&b64)
        .map_err(|e| format!("exec stdin: {e}"))?;
    handle
        .close_stdin()
        .map_err(|e| format!("exec close stdin: {e}"))?;
    loop {
        match handle
            .next_event(Some(UPLOAD_IO_TIMEOUT))
            .map_err(|e| format!("exec event: {e}"))?
        {
            Some(runtime::exec::ExecEvent::Exit { code }) => {
                return if code == 0 {
                    Ok(data.len() as u64)
                } else {
                    Err(format!("guest decode exited {code}"))
                };
            }
            Some(runtime::exec::ExecEvent::Error { message }) => return Err(message),
            Some(_) => {}
            None => return Err("exec connection closed".to_string()),
        }
    }
}

/// Spawn an async upload task for a host file.
///
/// Checks file size BEFORE reading, rejects symlink sources, and ensures the
/// destination path stays within `/home/developer/.uploads/<basename>`.
pub fn spawn_file_upload(
    mount_root: Option<MountRoot>,
    host_path: PathBuf,
    exec_sock: Option<PathBuf>,
    panel_id: u64,
    tx: mpsc::UnboundedSender<AppEvent>,
) {
    tokio::spawn(async move {
        let filename = host_path
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_else(|| "unknown".to_string());
        let remote_path = upload_path(&filename);

        let Some(mount_root) = mount_root else {
            let _ = tx.send(AppEvent::UploadFailed {
                panel_id,
                error: "No project mount for this panel; uploads require a mounted workspace."
                    .to_string(),
            });
            return;
        };

        // Reject symlink sources: use symlink_metadata to detect the link
        // itself rather than its target.
        match tokio::fs::symlink_metadata(&host_path).await {
            Ok(meta) => {
                if meta.file_type().is_symlink() {
                    let _ = tx.send(AppEvent::UploadFailed {
                        panel_id,
                        error: format!("Symlink not allowed: {}", host_path.display()),
                    });
                    return;
                }
            }
            Err(e) => {
                let _ = tx.send(AppEvent::UploadFailed {
                    panel_id,
                    error: format!("Stat {}: {}", host_path.display(), e),
                });
                return;
            }
        }

        // Check file size BEFORE reading the entire file into memory.
        match tokio::fs::metadata(&host_path).await {
            Ok(meta) => {
                if meta.len() > MAX_UPLOAD_SIZE {
                    let _ = tx.send(AppEvent::UploadFailed {
                        panel_id,
                        error: format!(
                            "File too large: {} ({} MB, max {} MB)",
                            filename,
                            meta.len() / (1024 * 1024),
                            MAX_UPLOAD_SIZE / (1024 * 1024)
                        ),
                    });
                    return;
                }
            }
            Err(e) => {
                let _ = tx.send(AppEvent::UploadFailed {
                    panel_id,
                    error: format!("Stat {}: {}", host_path.display(), e),
                });
                return;
            }
        }

        let data = match tokio::fs::read(&host_path).await {
            Ok(d) => d,
            Err(e) => {
                let _ = tx.send(AppEvent::UploadFailed {
                    panel_id,
                    error: format!("Read {}: {}", host_path.display(), e),
                });
                return;
            }
        };

        let _ = tx.send(AppEvent::UploadStarted {
            panel_id,
            filename: filename.clone(),
        });

        // Prefer the exec channel (no host write into the agent-writable
        // workspace); fall back to the guarded host write if it is unavailable.
        let size = match try_exec_upload(&exec_sock, &remote_path, &data).await {
            Some(r) => r,
            None => fs_upload(&mount_root, &remote_path, &data).await,
        };
        match size {
            Ok(size) => {
                let _ = tx.send(AppEvent::UploadComplete {
                    panel_id,
                    filename,
                    remote_path,
                    size,
                });
            }
            Err(e) => {
                let _ = tx.send(AppEvent::UploadFailed { panel_id, error: e });
            }
        }
    });
}

/// Send `data` over the exec channel when a socket is available. Returns `None`
/// when there is no socket or the channel is unusable (caller falls back).
async fn try_exec_upload(
    exec_sock: &Option<PathBuf>,
    remote_path: &str,
    data: &[u8],
) -> Option<Result<u64, String>> {
    let sock = exec_sock.clone()?;
    let rp = remote_path.to_string();
    let d = data.to_vec();
    tokio::task::spawn_blocking(move || exec_upload(&sock, &rp, &d))
        .await
        .ok()
        .and_then(|r| r.ok())
        .map(Ok)
}

/// Spawn an async upload task for raw bytes (e.g. clipboard image).
pub fn spawn_bytes_upload(
    mount_root: Option<MountRoot>,
    data: Vec<u8>,
    filename: String,
    exec_sock: Option<PathBuf>,
    panel_id: u64,
    tx: mpsc::UnboundedSender<AppEvent>,
) {
    tokio::spawn(async move {
        let remote_path = upload_path(&filename);

        let Some(mount_root) = mount_root else {
            let _ = tx.send(AppEvent::UploadFailed {
                panel_id,
                error: "No project mount for this panel; uploads require a mounted workspace."
                    .to_string(),
            });
            return;
        };

        if data.len() as u64 > MAX_UPLOAD_SIZE {
            let _ = tx.send(AppEvent::UploadFailed {
                panel_id,
                error: format!(
                    "Data too large: {} ({} MB, max {} MB)",
                    filename,
                    data.len() / (1024 * 1024),
                    MAX_UPLOAD_SIZE / (1024 * 1024)
                ),
            });
            return;
        }

        let _ = tx.send(AppEvent::UploadStarted {
            panel_id,
            filename: filename.clone(),
        });

        let size = match try_exec_upload(&exec_sock, &remote_path, &data).await {
            Some(r) => r,
            None => fs_upload(&mount_root, &remote_path, &data).await,
        };
        match size {
            Ok(size) => {
                let _ = tx.send(AppEvent::UploadComplete {
                    panel_id,
                    filename,
                    remote_path,
                    size,
                });
            }
            Err(e) => {
                let _ = tx.send(AppEvent::UploadFailed { panel_id, error: e });
            }
        }
    });
}

/// Format a byte count as a human-readable string.
pub fn format_size(bytes: u64) -> String {
    if bytes < 1024 {
        format!("{} B", bytes)
    } else if bytes < 1024 * 1024 {
        format!("{:.1} KB", bytes as f64 / 1024.0)
    } else {
        format!("{:.1} MB", bytes as f64 / (1024.0 * 1024.0))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_detect_file_paths_empty() {
        assert!(detect_file_paths("").is_empty());
        assert!(detect_file_paths("hello world").is_empty());
    }

    #[test]
    fn test_detect_file_paths_relative_ignored() {
        assert!(detect_file_paths("./relative/path.txt").is_empty());
        assert!(detect_file_paths("some/path").is_empty());
    }

    #[test]
    fn test_detect_file_paths_nonexistent() {
        assert!(detect_file_paths("/nonexistent/path/to/file.xyz").is_empty());
    }

    #[test]
    fn test_detect_file_paths_real_file() {
        // Cargo.toml exists at the project root.
        let manifest = env!("CARGO_MANIFEST_DIR");
        let cargo_toml = format!("{}/Cargo.toml", manifest);
        let paths = detect_file_paths(&cargo_toml);
        assert_eq!(paths.len(), 1);
        assert_eq!(paths[0].file_name().unwrap(), "Cargo.toml");
    }

    #[test]
    fn test_detect_file_paths_quoted() {
        let manifest = env!("CARGO_MANIFEST_DIR");
        let input = format!("'{}/Cargo.toml'", manifest);
        let paths = detect_file_paths(&input);
        assert_eq!(paths.len(), 1);
    }

    #[test]
    fn test_detect_file_paths_multiple_lines() {
        let manifest = env!("CARGO_MANIFEST_DIR");
        let input = format!("{}/Cargo.toml\n{}/src/lib.rs", manifest, manifest);
        let paths = detect_file_paths(&input);
        assert_eq!(paths.len(), 2);
    }

    #[test]
    fn test_encode_rgba_to_png_basic() {
        // 1x1 red pixel.
        let rgba = [255u8, 0, 0, 255];
        let png_bytes = encode_rgba_to_png(1, 1, &rgba).unwrap();
        // PNG magic number.
        assert_eq!(&png_bytes[..4], &[0x89, 0x50, 0x4E, 0x47]);
    }

    #[test]
    fn test_encode_rgba_to_png_larger() {
        // 10x10 transparent image.
        let rgba = vec![0u8; 10 * 10 * 4];
        let png_bytes = encode_rgba_to_png(10, 10, &rgba).unwrap();
        assert!(!png_bytes.is_empty());
        assert_eq!(&png_bytes[..4], &[0x89, 0x50, 0x4E, 0x47]);
    }

    #[test]
    fn test_format_size() {
        assert_eq!(format_size(0), "0 B");
        assert_eq!(format_size(512), "512 B");
        assert_eq!(format_size(1024), "1.0 KB");
        assert_eq!(format_size(1536), "1.5 KB");
        assert_eq!(format_size(1048576), "1.0 MB");
        assert_eq!(format_size(5 * 1024 * 1024), "5.0 MB");
    }

    // --- resolve_within_root ---

    #[test]
    fn test_resolve_within_root_normal() {
        let dir = tempfile::tempdir().unwrap();
        let file_path = dir.path().join("test.txt");
        std::fs::write(&file_path, b"hello").unwrap();
        let result = resolve_within_root(dir.path(), Path::new("test.txt"));
        assert!(result.is_some());
        assert_eq!(result.unwrap(), file_path.canonicalize().unwrap());
    }

    #[test]
    fn test_resolve_within_root_traversal_rejected() {
        let dir = tempfile::tempdir().unwrap();
        let result = resolve_within_root(dir.path(), Path::new("../etc/passwd"));
        assert!(result.is_none(), "traversal via .. must be rejected");
    }

    #[test]
    fn test_resolve_within_root_nonexistent_allowed() {
        // Non-existent paths are allowed as long as they don't escape.
        let dir = tempfile::tempdir().unwrap();
        let result = resolve_within_root(dir.path(), Path::new("nonexistent/file.txt"));
        assert!(result.is_some());
        assert!(result
            .unwrap()
            .starts_with(dir.path().canonicalize().unwrap()));
    }

    // --- host_upload_path ---

    /// A project at the guest home, as older versions put it.
    fn at_home(host: &Path) -> MountRoot {
        MountRoot {
            host: host.to_path_buf(),
            guest: "/home/developer".into(),
        }
    }

    #[test]
    fn test_host_upload_path_normal() {
        let dir = tempfile::tempdir().unwrap();
        let sub = dir.path().join("sub");
        std::fs::create_dir(&sub).unwrap();
        let file_path = sub.join("foo.txt");
        std::fs::write(&file_path, b"data").unwrap();
        let result = host_upload_path(&at_home(dir.path()), "/home/developer/sub/foo.txt");
        assert!(result.is_some());
        assert_eq!(result.unwrap(), file_path.canonicalize().unwrap());
    }

    #[test]
    fn test_host_upload_path_traversal_rejected() {
        let dir = tempfile::tempdir().unwrap();
        let result = host_upload_path(&at_home(dir.path()), "/home/developer/../../etc/passwd");
        assert!(
            result.is_none(),
            "traversal via .. in remote path must be rejected"
        );
    }

    #[test]
    fn test_host_upload_path_non_workspace_prefix() {
        let dir = tempfile::tempdir().unwrap();
        let mut root = at_home(dir.path());
        assert!(host_upload_path(&root, "/tmp/foo").is_none());
        // The guest home alone maps to the mount root itself (valid).
        assert!(host_upload_path(&root, "/home/developer").is_some());
        // In a folder of its own the project does not hold the home's uploads.
        root.guest = "/home/developer/app".into();
        assert!(host_upload_path(&root, "/home/developer/.uploads/a.png").is_none());
        assert!(host_upload_path(&root, "/home/developer/app/a.png").is_some());
        assert!(host_upload_path(&root, "/home/developer/apple").is_none());
    }

    // --- spawn_file_upload (async, integration-style) ---

    /// Helper: create a temp file with given content and return (dir, path).
    fn make_temp_file(content: &[u8]) -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("upload.bin");
        std::fs::write(&path, content).unwrap();
        (dir, path)
    }

    #[tokio::test]
    async fn test_spawn_file_upload_symlink_rejected() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("real_file");
        std::fs::write(&target, b"data").unwrap();
        let link = dir.path().join("link_file");
        #[cfg(unix)]
        std::os::unix::fs::symlink(&target, &link).unwrap();
        // A file symlink needs Developer Mode or admin on Windows; a junction
        // (the reparse point a normal user can create) must be rejected the
        // same way.
        #[cfg(windows)]
        {
            let target = dir.path().join("real_dir");
            std::fs::create_dir(&target).unwrap();
            let st = std::process::Command::new("cmd")
                .arg("/c")
                .arg("mklink")
                .arg("/J")
                .arg(&link)
                .arg(&target)
                .output()
                .unwrap();
            assert!(st.status.success(), "mklink /J failed: {st:?}");
        }

        let mount_root = at_home(dir.path());
        let (tx, mut rx) = mpsc::unbounded_channel();

        spawn_file_upload(Some(mount_root), link, None, 0, tx);

        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        let event = rx.try_recv().unwrap();
        match event {
            AppEvent::UploadFailed { error, .. } => {
                assert!(error.contains("Symlink"), "error: {}", error);
            }
            _ => panic!("expected UploadFailed, got a different event"),
        }
    }

    #[tokio::test]
    async fn test_spawn_file_upload_oversize_rejected() {
        let mount_dir = tempfile::tempdir().unwrap();
        let (_dir, path) = make_temp_file(&[0u8; (MAX_UPLOAD_SIZE + 1) as usize]);
        let (tx, mut rx) = mpsc::unbounded_channel();

        spawn_file_upload(Some(at_home(mount_dir.path())), path, None, 0, tx);

        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        let event = rx.try_recv().unwrap();
        match event {
            AppEvent::UploadFailed { error, .. } => {
                assert!(error.contains("too large"), "error: {}", error);
            }
            _ => panic!("expected UploadFailed, got a different event"),
        }
    }

    #[tokio::test]
    async fn test_spawn_file_upload_normal_accepted() {
        let mount_dir = tempfile::tempdir().unwrap();
        let (_dir, path) = make_temp_file(b"hello world");
        let (tx, mut rx) = mpsc::unbounded_channel();

        spawn_file_upload(Some(at_home(mount_dir.path())), path, None, 0, tx);

        // Events until it is over (a busy machine may take a while).
        let mut started = false;
        let mut completed = false;
        let wait = std::time::Duration::from_secs(30);
        while let Ok(Some(event)) = tokio::time::timeout(wait, rx.recv()).await {
            let over = matches!(
                event,
                AppEvent::UploadComplete { .. } | AppEvent::UploadFailed { .. }
            );
            match event {
                AppEvent::UploadStarted { .. } => started = true,
                AppEvent::UploadComplete { size, .. } => {
                    assert_eq!(size, 11);
                    completed = true;
                }
                AppEvent::UploadFailed { error, .. } => {
                    panic!("unexpected UploadFailed: {}", error);
                }
                _ => {}
            }
            if over {
                break;
            }
        }
        assert!(started, "expected UploadStarted");
        assert!(completed, "expected UploadComplete");
    }

    #[tokio::test]
    async fn exec_upload_sends_base64_then_closes_stdin() {
        use nanosb_platform::local::{LocalListener, LocalStream};
        use std::io::{Read, Write};

        let dir = tempfile::tempdir().unwrap();
        let sock = dir.path().join("exec.sock");
        let out = dir.path().join("out.bin");
        let listener = LocalListener::bind(&sock).unwrap();

        let out_c = out.clone();
        let server = std::thread::spawn(move || {
            let mut stream = listener.accept().unwrap();
            let read_frame = |s: &mut LocalStream| -> Option<Vec<u8>> {
                let mut len = [0u8; 4];
                s.read_exact(&mut len).ok()?;
                let mut buf = vec![0u8; u32::from_le_bytes(len) as usize];
                s.read_exact(&mut buf).ok()?;
                Some(buf)
            };
            let write_frame = |s: &mut LocalStream, body: &[u8]| {
                s.write_all(&(body.len() as u32).to_le_bytes()).unwrap();
                s.write_all(body).unwrap();
                s.flush().unwrap();
            };

            let mut req = read_frame(&mut stream).expect("request frame");
            if serde_json::from_slice::<serde_json::Value>(&req).unwrap()["type"] == "hello" {
                // Answer the v2 offer like a pre-v2 guest agent.
                write_frame(
                    &mut stream,
                    br#"{"type":"error","message":"missing field"}"#,
                );
                req = read_frame(&mut stream).expect("request frame");
            }
            let req: serde_json::Value = serde_json::from_slice(&req).unwrap();
            assert_eq!(req["workload_user"], true, "the agent can edit it");
            let mut b64 = String::new();
            while let Some(frame) = read_frame(&mut stream) {
                let v: serde_json::Value = serde_json::from_slice(&frame).unwrap();
                match v.get("type").and_then(|t| t.as_str()) {
                    Some("stdin") => b64.push_str(v.get("data").and_then(|d| d.as_str()).unwrap()),
                    Some("stdin_close") => {
                        use base64::Engine;
                        let data = base64::engine::general_purpose::STANDARD
                            .decode(&b64)
                            .unwrap();
                        std::fs::write(&out_c, &data).unwrap();
                        write_frame(&mut stream, br#"{"type":"exit","code":0}"#);
                        break;
                    }
                    _ => {}
                }
            }
        });

        let payload = b"binary\x00payload\xff";
        let n = exec_upload(&sock, out.to_str().unwrap(), payload).unwrap();
        assert_eq!(n as usize, payload.len());
        server.join().unwrap();
        assert_eq!(std::fs::read(&out).unwrap(), payload);
    }
}
