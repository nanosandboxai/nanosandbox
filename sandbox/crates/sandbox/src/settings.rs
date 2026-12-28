//! User settings with TOML config file load/save and tool detection.
//!
//! Settings are stored in `~/.nanosandbox/config.toml` and control git sync
//! behaviour and preferred tool configuration.

use serde::{Deserialize, Serialize};
use std::path::PathBuf;

// ---------------------------------------------------------------------------
// Default‐value helper functions (used by serde)
// ---------------------------------------------------------------------------

fn default_false() -> bool {
    false
}

fn default_true() -> bool {
    true
}

fn default_editor() -> String {
    "auto".to_string()
}

fn default_theme() -> String {
    "nanosandbox".to_string()
}

// ---------------------------------------------------------------------------
// Settings structs
// ---------------------------------------------------------------------------

/// Controls automatic git synchronisation between the sandbox clone and the
/// source repository.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct GitSyncSettings {
    /// Whether to automatically sync branches back to the source repo.
    /// WARNING: when enabled this modifies local repository branches automatically.
    #[serde(default = "default_false")]
    pub auto_sync: bool,
    /// Show a notification when the sandbox auto-commits on teardown.
    #[serde(default = "default_true")]
    pub notify_on_commit: bool,
}

impl Default for GitSyncSettings {
    fn default() -> Self {
        Self {
            auto_sync: default_false(),
            notify_on_commit: default_true(),
        }
    }
}

/// Preferred tools for interacting with the sandbox from the host.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ToolSettings {
    /// Preferred tool for the `/open` command. `"auto"` detects the first
    /// available tool from [`KNOWN_TOOLS`].
    #[serde(default = "default_editor")]
    pub editor: String,
    /// Optional custom command template. Use `{path}` as a placeholder for the
    /// file/directory path.
    #[serde(default)]
    pub custom_command: Option<String>,
}

impl Default for ToolSettings {
    fn default() -> Self {
        Self {
            editor: default_editor(),
            custom_command: None,
        }
    }
}

/// UI appearance settings.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct UiSettings {
    /// Built-in theme name (e.g. "nanosandbox", "dracula", "catppuccin").
    #[serde(default = "default_theme")]
    pub theme: String,
    /// Show each code agent's glyph (in its brand colour) next to its name in
    /// the TUI sidebar, tab strip and `/add` list. Toggled with `/icons`.
    #[serde(default = "default_true")]
    pub agent_icons: bool,
}

impl Default for UiSettings {
    fn default() -> Self {
        Self {
            theme: default_theme(),
            agent_icons: true,
        }
    }
}

/// Top-level user settings, persisted as TOML.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct UserSettings {
    /// Git synchronisation settings.
    #[serde(default)]
    pub gitsync: GitSyncSettings,
    /// Tool / editor settings.
    #[serde(default)]
    pub tools: ToolSettings,
    /// UI appearance settings.
    #[serde(default)]
    pub ui: UiSettings,
}

impl UserSettings {
    /// Returns the default config file path: `~/.nanosandbox/config.toml`.
    pub fn config_path() -> PathBuf {
        nanosb_platform::sys::nanosb_home().join("config.toml")
    }

    /// Load settings from the default config path (up to v0.3.0 that was
    /// `~/.nanosandbox/config.toml` also with a `NANOSB_HOME`: read when there is
    /// none yet). Returns defaults if the file is missing or cannot be parsed.
    pub fn load() -> Self {
        Self::load_from(&crate::project::file_to_read("config.toml"))
    }

    /// Load settings from a specific path.
    /// Returns defaults if the file is missing or cannot be parsed.
    pub fn load_from(path: &std::path::Path) -> Self {
        match std::fs::read_to_string(path) {
            Ok(contents) => toml::from_str(&contents).unwrap_or_default(),
            Err(_) => Self::default(),
        }
    }

    /// Save settings to the default config path, creating parent directories
    /// if necessary.
    pub fn save(&self) -> std::io::Result<()> {
        self.save_to(&Self::config_path())
    }

    /// Save settings to a specific path, creating parent directories if
    /// necessary.
    pub fn save_to(&self, path: &std::path::Path) -> std::io::Result<()> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let content = toml::to_string_pretty(self).map_err(std::io::Error::other)?;
        std::fs::write(path, content)
    }
}

// ---------------------------------------------------------------------------
// Tool detection
// ---------------------------------------------------------------------------

/// Metadata for a known external tool.
#[derive(Debug, Clone, PartialEq)]
pub struct ToolInfo {
    /// Human-readable name shown in UI.
    pub name: &'static str,
    /// Binary name to look up on `$PATH`.
    pub binary: &'static str,
    /// Whether the tool runs inside the terminal (TUI) as opposed to opening
    /// a separate GUI window.
    pub is_tui: bool,
    /// macOS application name for `open -a` fallback (GUI tools only).
    pub macos_app: Option<&'static str>,
}

/// Well-known tools that nanosandbox can open, ordered by detection priority.
pub const KNOWN_TOOLS: &[ToolInfo] = &[
    ToolInfo {
        name: "gitui",
        binary: "gitui",
        is_tui: true,
        macos_app: None,
    },
    ToolInfo {
        name: "lazygit",
        binary: "lazygit",
        is_tui: true,
        macos_app: None,
    },
    ToolInfo {
        name: "tig",
        binary: "tig",
        is_tui: true,
        macos_app: None,
    },
    ToolInfo {
        name: "vscode",
        binary: "code",
        is_tui: false,
        macos_app: Some("Visual Studio Code"),
    },
    ToolInfo {
        name: "cursor",
        binary: "cursor",
        is_tui: false,
        macos_app: Some("Cursor"),
    },
    ToolInfo {
        name: "gitkraken",
        binary: "gitkraken",
        is_tui: false,
        macos_app: Some("GitKraken"),
    },
    ToolInfo {
        name: "fork",
        binary: "fork",
        is_tui: false,
        macos_app: Some("Fork"),
    },
];

/// Check whether a binary is available on `$PATH` using the `which` command.
pub fn is_tool_available(name: &str) -> bool {
    tool_probe(name)
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

/// The `which <name>` command [`is_tool_available`] runs: no console window
/// on Windows, and none of the caller's descriptors on macOS (a GUI front
/// end such as the desktop may be making a socket on another thread).
fn tool_probe(name: &str) -> std::process::Command {
    let mut cmd = std::process::Command::new("which");
    cmd.arg(name)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    nanosb_platform::process::command_no_window(&mut cmd);
    nanosb_platform::process::no_inherited_fds(&mut cmd);
    cmd
}

/// Resolve an editor preference to a `(binary, is_tui)` pair.
///
/// - `"auto"` — returns the first available tool from [`KNOWN_TOOLS`].
/// - Any other value — looks up by name or binary in [`KNOWN_TOOLS`]; if found
///   and available, returns it. If the name isn't in the known list but *is*
///   available on PATH, returns it as a non-TUI tool.
pub fn resolve_tool(editor_pref: &str) -> Option<(&'static str, bool)> {
    if editor_pref == "auto" {
        for tool in KNOWN_TOOLS {
            if is_tool_available(tool.binary) {
                return Some((tool.binary, tool.is_tui));
            }
        }
        return None;
    }

    // Look up by name or binary in the known list.
    for tool in KNOWN_TOOLS {
        if tool.name == editor_pref || tool.binary == editor_pref {
            if is_tool_available(tool.binary) {
                return Some((tool.binary, tool.is_tui));
            }
            return None;
        }
    }

    // Unknown tool name — caller should fall back to `custom_command`.
    None
}

/// Look up the macOS application name for a tool (by name or binary).
/// Returns `None` if the tool is not known or has no macOS app name.
pub fn macos_app_name(editor_pref: &str) -> Option<&'static str> {
    KNOWN_TOOLS
        .iter()
        .find(|t| t.name == editor_pref || t.binary == editor_pref)
        .and_then(|t| t.macos_app)
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    #[test]
    fn agent_icons_defaults_on() {
        assert!(UserSettings::default().ui.agent_icons);
    }

    #[test]
    fn old_config_without_key_loads_icons_on() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        std::fs::write(&path, "[ui]\ntheme = \"dracula\"\n").unwrap();
        let s = UserSettings::load_from(&path);
        assert_eq!(s.ui.theme, "dracula");
        assert!(s.ui.agent_icons);
    }

    #[test]
    fn agent_icons_round_trips() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        let mut s = UserSettings::default();
        s.ui.agent_icons = false;
        s.save_to(&path).unwrap();
        assert!(!UserSettings::load_from(&path).ui.agent_icons);
    }

    use super::*;

    #[test]
    fn test_default_settings() {
        let s = UserSettings::default();
        assert!(!s.gitsync.auto_sync);
        assert!(s.gitsync.notify_on_commit);
        assert_eq!(s.tools.editor, "auto");
        assert!(s.tools.custom_command.is_none());
    }

    #[test]
    fn test_load_missing_file_returns_defaults() {
        let s = UserSettings::load_from(std::path::Path::new("/tmp/nonexistent_nanosb_cfg.toml"));
        assert_eq!(s, UserSettings::default());
    }

    #[test]
    fn test_save_and_load_roundtrip() {
        let dir = tempfile::tempdir().expect("create tempdir");
        let path = dir.path().join("config.toml");

        let mut settings = UserSettings::default();
        settings.gitsync.auto_sync = true;
        settings.tools.editor = "lazygit".to_string();
        settings.tools.custom_command = Some("vim {path}".to_string());

        settings.save_to(&path).expect("save");
        let loaded = UserSettings::load_from(&path);
        assert_eq!(loaded, settings);
    }

    #[test]
    fn test_config_path() {
        let p = UserSettings::config_path();
        let p_str = p.to_string_lossy();
        assert!(
            p_str.ends_with("config.toml"),
            "path should end with config.toml: {p_str}"
        );
        assert!(
            p.starts_with(nanosb_platform::sys::nanosb_home()),
            "path should be under the nanosandbox home: {p_str}"
        );
    }

    #[test]
    fn test_detect_tool_returns_false_for_fake() {
        assert!(!is_tool_available("definitely_not_a_real_tool_xyz_123"));
    }

    /// The probe is `which <name>` with no stdin, and it still runs with
    /// the descriptor guard (`no_inherited_fds`: on macOS a `pre_exec`
    /// hook) in place.
    #[test]
    fn tool_probe_runs_which_without_inherited_descriptors() {
        let cmd = tool_probe("sh");
        assert_eq!(cmd.get_program(), "which");
        assert_eq!(cmd.get_args().collect::<Vec<_>>(), ["sh"]);
        #[cfg(unix)]
        assert!(is_tool_available("sh"), "sh is on PATH on every Unix host");
    }

    /// A socket of the caller that is not close-on-exec (what a macOS
    /// socket is between `socket` and `fcntl`) is not handed to the probe:
    /// a stand-in `which` on `PATH` reports whether it holds the fd.
    #[cfg(target_os = "macos")]
    #[test]
    fn tool_probe_holds_no_caller_socket() {
        use std::os::fd::AsRawFd;
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let fd = listener.as_raw_fd();
        // SAFETY: flags of a descriptor this test owns.
        unsafe {
            let flags = libc::fcntl(fd, libc::F_GETFD);
            assert_ne!(flags, -1);
            assert_eq!(libc::fcntl(fd, libc::F_SETFD, flags & !libc::FD_CLOEXEC), 0);
        }
        // `which` exits 0 only when fd is closed in it.
        let which = dir.path().join("which");
        std::fs::write(
            &which,
            format!("#!/bin/sh\nif [ -e /dev/fd/{fd} ]; then exit 1; fi\nexit 0\n"),
        )
        .unwrap();
        std::fs::set_permissions(&which, std::fs::Permissions::from_mode(0o755)).unwrap();
        let mut cmd = tool_probe("anything");
        cmd.env("PATH", dir.path());
        let status = cmd.status().unwrap();
        assert!(status.success(), "fd {fd} was handed to the probe");
        drop(listener);
    }
}
