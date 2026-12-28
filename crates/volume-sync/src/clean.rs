//! Get a private copy of a disk ready to leave the device: what was deleted goes out of
//! it, and the files that look like secrets are listed.
//!
//! A VM does that (`nanosb_cli::volume_helper`). It reads a file system that a sandbox
//! wrote, so it is started and heard by **a process of its own**, which holds no
//! credential, key or access (V15). That also keeps the VM engine out of this crate.

use std::path::Path;
use std::process::{Command, Stdio};

use runtime_config::volume_helper::SecretFiles;

use crate::client::ARGUMENT;
use crate::error::{Error, Result};

/// The second argument of that process; the third is the disk. It prints the list as
/// JSON. It ends when its standard input does, and the VM with it.
pub const CLEAN: &str = "clean";

/// Clean `disk`, which nothing else uses. After an error it must not be sent.
pub fn clean(home: &Path, disk: &Path) -> Result<SecretFiles> {
    let failed = |why: String| {
        Error::Not(format!(
            "the disk was not cleaned, so nothing was sent: {why}"
        ))
    };
    let exe = nanosb_host::agent::supervisor_exe_default().map_err(|e| failed(e.to_string()))?;
    let mut child = Command::new(exe)
        .args([ARGUMENT, CLEAN])
        .arg(disk)
        .env("NANOSB_HOME", home)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| failed(e.to_string()))?;
    // Open until the process has ended: `wait_with_output` would close it.
    let input = child.stdin.take();
    let out = child.wait_with_output();
    drop(input);
    let out = out.map_err(|e| failed(e.to_string()))?;
    if !out.status.success() {
        let said = String::from_utf8_lossy(&out.stderr);
        return Err(failed(said.trim().to_string()));
    }
    serde_json::from_slice(&out.stdout).map_err(|e| failed(e.to_string()))
}
