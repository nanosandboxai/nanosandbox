//! The app's settings: `$NANOSB_HOME/desktop/settings.json`.
//!
//! Rust owns the file: the WebView reads it with `settings_get` and changes
//! it with `settings_set(patch)` (a JSON merge patch), never by writing it.
//! It is versioned ([`SETTINGS_VERSION`]) and written atomically (tmp file,
//! fsync, rename, fsync the directory).
//!
//! Loading is lenient: a missing file is the built-in defaults; an
//! unreadable or corrupt file is moved to `settings.json.bak` and the
//! defaults are used; a file a newer app wrote (a higher `version`) is read
//! for the values this app knows but never written (read-only); unknown
//! fields are kept and written back unchanged; a field with a wrong type or
//! an out-of-range value falls back to its built-in value. Each fallback is a
//! notice the user sees.
//!
//! Secrets are never stored here: provider key values and secret
//! environment variable values live in the encrypted secret store ([`crate::keys`],
//! [`crate::env_vars`]).

use std::collections::BTreeMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use ts_rs::TS;

use crate::artifact_store::ArtifactEntry;
use crate::entry_store::Entry;
use crate::error::{ApiError, ApiErrorCode};
use crate::mcp_store::McpEntry;
use crate::persist::PersistedWorkspace;
use crate::skill_store::{CatalogSetting, SkillEntry};
use crate::store::Layout;

/// The settings file under `$NANOSB_HOME/desktop`.
pub const SETTINGS_FILE: &str = "settings.json";
/// The schema version this app reads and writes.
pub const SETTINGS_VERSION: u32 = 1;

/// Terminal font sizes (px) the app accepts.
pub const FONT_SIZE_MIN: u32 = 10;
pub const FONT_SIZE_MAX: u32 = 20;
/// Terminal scrollback (lines) the app accepts.
pub const SCROLLBACK_MIN: u32 = 1_000;
pub const SCROLLBACK_MAX: u32 = 100_000;
/// The most vCPUs / memory (MiB) a default may ask for.
pub const MAX_CPUS: u32 = 64;
pub const MIN_MEMORY_MB: u32 = 256;
pub const MAX_MEMORY_MB: u32 = 256 * 1024;

/// Where New sandbox's project comes from.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub enum ProjectDefault {
    /// The title bar's selected project, else the focused pane's, else the
    /// most recent one (the behaviour before this setting existed).
    #[default]
    LastUsed,
    /// Start with no project unless the title bar has one selected.
    Ask,
}

/// What New sandbox starts with (the sheet can still override each value).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(default)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct SandboxDefaults {
    /// The pre-selected agent (`/add` name); `None` = the first in the catalog.
    pub agent: Option<String>,
    /// Default model per agent (`/add` name → model id).
    pub models: BTreeMap<String, String>,
    /// vCPUs; `None` = each agent's built-in value.
    pub cpus: Option<u32>,
    /// Memory in MiB; `None` = each agent's built-in value.
    pub memory_mb: Option<u32>,
    /// Sandbox lifetime; `None` = no timeout.
    #[ts(type = "number | null")]
    pub timeout_secs: Option<u64>,
    /// `default` | `accept-edits` | `allow-all`; `None` = `default`.
    pub permissions: Option<String>,
    pub project: ProjectDefault,
    /// Fields this app does not know (a newer app wrote them): kept as they
    /// are and written back unchanged.
    #[serde(flatten)]
    #[ts(skip)]
    pub extra: Map<String, Value>,
}

/// Provider keys: where agent creation may look besides the app's own
/// environment and the secret store.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(default)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct KeySettings {
    /// Run the login shell once at launch and import the known provider key
    /// names from it (off by default).
    pub import_login_shell: bool,
    /// Provider keys the user added in Settings (names and agents only: a
    /// value lives in the encrypted secret store).
    pub custom: Vec<CustomKey>,
    /// Fields this app does not know (a newer app wrote them): kept as they
    /// are and written back unchanged.
    #[serde(flatten)]
    #[ts(skip)]
    pub extra: Map<String, Value>,
}

/// A provider key the user added (Settings → Provider keys → Add key).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(default)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct CustomKey {
    /// The environment variable name.
    pub name: String,
    /// The agents (`/add` names) it is passed to; empty = every agent.
    pub agents: Vec<String>,
    /// Fields this app does not know (a newer app wrote them): kept as they
    /// are and written back unchanged.
    #[serde(flatten)]
    #[ts(skip)]
    pub extra: Map<String, Value>,
}

/// `keys.custom` without the entries that are not objects (a newer or
/// hand-edited file), one notice each; the object entries are then read
/// and checked by [`Settings::sanitize`].
fn tolerant_keys(saved: Option<&Value>, notices: &mut Vec<String>) -> Option<Value> {
    let mut keys = saved?.clone();
    if let Some(Value::Array(items)) = keys.get_mut("custom") {
        let before = items.len();
        items.retain(|i| match i {
            Value::Object(o) => {
                let name_ok = o.get("name").is_none_or(Value::is_string);
                let agents_ok = o.get("agents").is_none_or(|a| {
                    a.as_array()
                        .is_some_and(|list| list.iter().all(Value::is_string))
                });
                name_ok && agents_ok
            }
            _ => false,
        });
        for _ in items.len()..before {
            notices
                .push("keys.custom: an entry is not a key name and agents; it is ignored".into());
        }
    }
    Some(keys)
}

/// The Environment store, and the app-wide variables of earlier versions
/// (read once, to move them into the stores: [`crate::entry_migrate`]).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(default)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct EnvSettings {
    /// The app-wide variables of earlier versions, in the order they were
    /// added (a secret's value under `env:<NAME>` in the secret store, never
    /// here). Only read, by the one-time move into the stores; not written
    /// once empty, and not in the WebView's type.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    #[ts(skip)]
    pub vars: Vec<EnvEntry>,
    /// The Environment store's entries ([`crate::entry_store`]): plain
    /// values, in the order they were added.
    pub entries: Vec<Entry>,
    /// Fields this app does not know (a newer app wrote them): kept as they
    /// are and written back unchanged.
    #[serde(flatten)]
    #[ts(skip)]
    pub extra: Map<String, Value>,
}

/// The Secrets store ([`crate::entry_store`]).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(default)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct SecretSettings {
    /// The entries, in the order they were added. Never a value: each
    /// value lives only in the encrypted secret store (account
    /// `secret:<id>`).
    pub entries: Vec<Entry>,
    /// Fields this app does not know (a newer app wrote them): kept as they
    /// are and written back unchanged.
    #[serde(flatten)]
    #[ts(skip)]
    pub extra: Map<String, Value>,
}

/// The Skills store ([`crate::skill_store`]).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(default)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct SkillSettings {
    /// The entries, in the order they were added (never a skill's content).
    pub entries: Vec<SkillEntry>,
    /// The custom skill catalogs (in the order added) and the built-ins'
    /// on/off switches ([`crate::skill_store::CatalogSetting`]).
    pub catalogs: Vec<CatalogSetting>,
    /// Fields this app does not know (a newer app wrote them): kept as they
    /// are and written back unchanged.
    #[serde(flatten)]
    #[ts(skip)]
    pub extra: Map<String, Value>,
}

/// The Artifacts library ([`crate::artifact_store`]).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(default)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct ArtifactSettings {
    /// The files, in the order they were added (never their content).
    pub entries: Vec<ArtifactEntry>,
    /// Fields this app does not know (a newer app wrote them): kept as they
    /// are and written back unchanged.
    #[serde(flatten)]
    #[ts(skip)]
    pub extra: Map<String, Value>,
}

/// The MCP store ([`crate::mcp_store`]).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(default)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct McpSettings {
    /// The servers, in the order they were added (never a secret value).
    pub entries: Vec<McpEntry>,
    /// The custom MCP catalogs and the built-in registry's switch.
    pub catalogs: Vec<CatalogSetting>,
    /// The sign-in proxy ([`crate::mcp_broker`]); written only by the app.
    pub broker: McpBrokerSettings,
    /// Fields this app does not know (a newer app wrote them): kept as they
    /// are and written back unchanged.
    #[serde(flatten)]
    #[ts(skip)]
    pub extra: Map<String, Value>,
}

/// `mcp.broker`: the MCP sign-in proxy's settings.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(default)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct McpBrokerSettings {
    /// The loopback port the proxy listens on: chosen by the OS on the
    /// first start and kept, so agent configs stay valid across restarts.
    pub port: Option<u16>,
    /// Fields this app does not know: kept and written back unchanged.
    #[serde(flatten)]
    #[ts(skip)]
    pub extra: Map<String, Value>,
}

/// One environment variable as stored: a name, and a value only when it is
/// not secret.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(default)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct EnvEntry {
    pub name: String,
    /// The value of a non-secret variable; always `None` for a secret (its
    /// value is in the secret store).
    pub value: Option<String>,
    pub secret: bool,
    /// Fields this app does not know (a newer app wrote them): kept as they
    /// are and written back unchanged.
    #[serde(flatten)]
    #[ts(skip)]
    pub extra: Map<String, Value>,
}

/// `env.vars` without the entries that are not objects of the right shape
/// (a newer or hand-edited file), one notice each.
fn tolerant_env(saved: Option<&Value>, notices: &mut Vec<String>) -> Option<Value> {
    let mut env = saved?.clone();
    if let Some(Value::Array(items)) = env.get_mut("vars") {
        let before = items.len();
        items.retain(|i| match i {
            Value::Object(o) => {
                o.get("name").is_some_and(Value::is_string)
                    && o.get("value").is_none_or(|v| v.is_string() || v.is_null())
                    && o.get("secret").is_none_or(Value::is_boolean)
            }
            _ => false,
        });
        for _ in items.len()..before {
            notices.push("env.vars: an entry is not a variable; it is ignored".into());
        }
    }
    tolerant_entries("env", &mut env, notices);
    Some(env)
}

/// `<section>.entries` without the items that are not store entries of the
/// right shape (a newer or hand-edited file), one notice each.
fn tolerant_entries(section: &str, value: &mut Value, notices: &mut Vec<String>) {
    let Some(Value::Array(items)) = value.get_mut("entries") else {
        return;
    };
    let before = items.len();
    items.retain(|i| match i {
        Value::Object(o) => {
            ["id", "name", "variable"]
                .iter()
                .all(|k| o.get(*k).is_some_and(Value::is_string))
                && o.get("value").is_none_or(|v| v.is_string() || v.is_null())
                && o.get("default").is_none_or(Value::is_boolean)
                && o.get("changed_ms").is_none_or(Value::is_u64)
        }
        _ => false,
    });
    for _ in items.len()..before {
        notices.push(format!(
            "{section}.entries: an item is not an entry; it is ignored"
        ));
    }
}

/// `secrets` with only well-formed entries (see [`tolerant_entries`]).
fn tolerant_secrets(saved: Option<&Value>, notices: &mut Vec<String>) -> Option<Value> {
    let mut secrets = saved?.clone();
    tolerant_entries("secrets", &mut secrets, notices);
    Some(secrets)
}

/// `artifacts` with only the `entries` items that read as an
/// [`ArtifactEntry`], one notice each.
fn tolerant_artifacts(saved: Option<&Value>, notices: &mut Vec<String>) -> Option<Value> {
    let mut artifacts = saved?.clone();
    if let Some(Value::Array(items)) = artifacts.get_mut("entries") {
        let before = items.len();
        items.retain(|i| serde_json::from_value::<ArtifactEntry>(i.clone()).is_ok());
        for _ in items.len()..before {
            notices.push("artifacts.entries: an item is not a file; it is ignored".into());
        }
    }
    Some(artifacts)
}

/// `skills` with only the `entries` items that read as a [`SkillEntry`] (a
/// newer or hand-edited file), one notice each.
fn tolerant_skills(saved: Option<&Value>, notices: &mut Vec<String>) -> Option<Value> {
    let mut skills = saved?.clone();
    if let Some(Value::Array(items)) = skills.get_mut("entries") {
        let before = items.len();
        items.retain(|i| serde_json::from_value::<SkillEntry>(i.clone()).is_ok());
        for _ in items.len()..before {
            notices.push("skills.entries: an item is not a skill; it is ignored".into());
        }
    }
    if let Some(Value::Array(items)) = skills.get_mut("catalogs") {
        let before = items.len();
        items.retain(|i| serde_json::from_value::<CatalogSetting>(i.clone()).is_ok());
        for _ in items.len()..before {
            notices.push("skills.catalogs: an item is not a catalog; it is ignored".into());
        }
    }
    Some(skills)
}

/// `mcp` with only the `entries` and `catalogs` items that read as an
/// [`McpEntry`] / [`CatalogSetting`], one notice each.
fn tolerant_mcp(saved: Option<&Value>, notices: &mut Vec<String>) -> Option<Value> {
    let mut mcp = saved?.clone();
    if let Some(Value::Array(items)) = mcp.get_mut("entries") {
        let before = items.len();
        items.retain(|i| serde_json::from_value::<McpEntry>(i.clone()).is_ok());
        for _ in items.len()..before {
            notices.push("mcp.entries: an item is not an MCP server; it is ignored".into());
        }
    }
    if let Some(Value::Array(items)) = mcp.get_mut("catalogs") {
        let before = items.len();
        items.retain(|i| serde_json::from_value::<CatalogSetting>(i.clone()).is_ok());
        for _ in items.len()..before {
            notices.push("mcp.catalogs: an item is not a catalog; it is ignored".into());
        }
    }
    Some(mcp)
}

/// xterm's cursor shapes.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "lowercase")]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub enum CursorStyle {
    #[default]
    Block,
    Bar,
    Underline,
}

/// Every terminal pane's look (applied live).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(default)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct TerminalSettings {
    /// Font size in px ([`FONT_SIZE_MIN`]..=[`FONT_SIZE_MAX`]).
    pub font_size: u32,
    /// Lines kept per terminal ([`SCROLLBACK_MIN`]..=[`SCROLLBACK_MAX`]).
    pub scrollback: u32,
    pub cursor_style: CursorStyle,
    pub cursor_blink: bool,
    /// Fields this app does not know (a newer app wrote them): kept as they
    /// are and written back unchanged.
    #[serde(flatten)]
    #[ts(skip)]
    pub extra: Map<String, Value>,
}

impl Default for TerminalSettings {
    fn default() -> Self {
        Self {
            font_size: 12,
            scrollback: 5_000,
            cursor_style: CursorStyle::Block,
            cursor_blink: true,
            extra: Map::new(),
        }
    }
}

/// The app's colour theme.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "lowercase")]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub enum ThemePref {
    #[default]
    Dark,
    Light,
    System,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(default)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct AppearanceSettings {
    pub theme: ThemePref,
    /// The layout of a new (empty) workspace; the Workspace's toggle still
    /// switches the current one.
    pub default_layout: Layout,
    /// The theme the WebView used to keep in `localStorage` has been moved
    /// here (done once).
    pub theme_migrated: bool,
    /// Fields this app does not know (a newer app wrote them): kept as they
    /// are and written back unchanged.
    #[serde(flatten)]
    #[ts(skip)]
    pub extra: Map<String, Value>,
}

/// In-app updates ([`crate::updater`]).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(default)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct UpdateSettings {
    /// Look for a new version at launch and every 12 hours.
    pub auto_check: bool,
    /// Install a downloaded update when the app quits (else only on
    /// "Restart to update").
    pub install_on_quit: bool,
    /// Fields this app does not know (a newer app wrote them): kept as they
    /// are and written back unchanged.
    #[serde(flatten)]
    #[ts(skip)]
    pub extra: Map<String, Value>,
}

impl Default for UpdateSettings {
    fn default() -> Self {
        Self {
            auto_check: true,
            install_on_quit: false,
            extra: Map::new(),
        }
    }
}

/// `settings.json`. Never holds a secret.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(default)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct Settings {
    pub version: u32,
    pub defaults: SandboxDefaults,
    pub keys: KeySettings,
    /// App-wide environment variables (names and non-secret values only)
    /// and the Environment store's entries.
    pub env: EnvSettings,
    /// The Secrets store's entries (never a value).
    pub secrets: SecretSettings,
    /// The Skills store's entries ([`crate::skill_store`]; their content is
    /// in `desktop/skills/<id>/SKILL.md`).
    pub skills: SkillSettings,
    /// The Artifacts library's files ([`crate::artifact_store`]; their
    /// content is in `desktop/artifacts/<id>/content`).
    pub artifacts: ArtifactSettings,
    /// The MCP store's servers and catalogs ([`crate::mcp_store`]; secret
    /// values are in the secret store).
    pub mcp: McpSettings,
    pub terminal: TerminalSettings,
    pub appearance: AppearanceSettings,
    /// In-app updates: automatic checks, install on quit.
    pub updates: UpdateSettings,
    /// Custom keyboard shortcuts: action id (`new-sandbox`, `focus-1`, …) →
    /// binding (`"Meta+Shift+KeyK"`, see [`valid_binding`]) or `None`
    /// (unbound). An action that is not listed keeps its default; ids this
    /// app does not know are kept and ignored. In a patch, `shortcuts`
    /// replaces the whole map (so `null` inside it can mean "unbound").
    pub shortcuts: BTreeMap<String, Option<String>>,
    /// Fields this app does not know (a newer app wrote them): kept as they
    /// are and written back unchanged.
    #[serde(flatten)]
    #[ts(skip)]
    pub extra: Map<String, Value>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            version: SETTINGS_VERSION,
            defaults: SandboxDefaults::default(),
            keys: KeySettings::default(),
            env: EnvSettings::default(),
            secrets: SecretSettings::default(),
            skills: SkillSettings::default(),
            artifacts: ArtifactSettings::default(),
            mcp: McpSettings::default(),
            terminal: TerminalSettings::default(),
            appearance: AppearanceSettings::default(),
            updates: UpdateSettings::default(),
            shortcuts: BTreeMap::new(),
            extra: Map::new(),
        }
    }
}

/// What `settings_get` returns: the settings, and what was wrong with the
/// saved file (each such value now uses its built-in default).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct SettingsView {
    pub settings: Settings,
    pub notices: Vec<String>,
    /// The file was written by a newer app (a higher `version`): its known
    /// values are used, but this app never writes it.
    pub read_only: bool,
    /// How many saves this app made since it started (see [`SavedSettings`]).
    #[ts(type = "number")]
    pub revision: u64,
}

/// The settings after a save, numbered: what `settings_set` returns and
/// what `app://settings` broadcasts. The revision grows by one with every
/// save (from 0 at launch), so a page that gets the response and the
/// broadcasts in any order keeps the highest and never goes back to an
/// older state.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct SavedSettings {
    #[ts(type = "number")]
    pub revision: u64,
    pub settings: Settings,
}

// ── Validation ────────────────────────────────────────────────────────────

/// A binding's modifiers, in their canonical order.
const SHORTCUT_MODS: &[&str] = &["Meta", "Ctrl", "Alt", "Shift"];
/// Named `KeyboardEvent.code`s a binding may end in (besides `KeyA`–`KeyZ`,
/// `Digit0`–`Digit9` and `F1`–`F12`).
const SHORTCUT_KEYS: &[&str] = &[
    "Enter",
    "Tab",
    "Space",
    "Backspace",
    "Delete",
    "Escape",
    "Insert",
    "Home",
    "End",
    "PageUp",
    "PageDown",
    "ArrowUp",
    "ArrowDown",
    "ArrowLeft",
    "ArrowRight",
    "BracketLeft",
    "BracketRight",
    "Slash",
    "Backslash",
    "Comma",
    "Period",
    "Minus",
    "Equal",
    "Semicolon",
    "Quote",
    "Backquote",
];

/// Whether `code` is a key a binding may end in.
fn shortcut_key(code: &str) -> bool {
    let one = |rest: &str, ok: fn(&u8) -> bool| {
        rest.len() == 1 && rest.as_bytes().first().is_some_and(ok)
    };
    if let Some(rest) = code.strip_prefix("Key") {
        return one(rest, u8::is_ascii_uppercase);
    }
    if let Some(rest) = code.strip_prefix("Digit") {
        return one(rest, u8::is_ascii_digit);
    }
    if let Some(n) = code.strip_prefix('F').and_then(|n| n.parse::<u8>().ok()) {
        return (1..=12).contains(&n) && code == format!("F{n}");
    }
    SHORTCUT_KEYS.contains(&code)
}

/// Whether `binding` is a canonical key binding: modifiers from `Meta`,
/// `Ctrl`, `Alt`, `Shift` (each at most once, in that order), then one
/// `KeyboardEvent.code` (`KeyK`, `Digit1`, `Enter`, `BracketRight`, `F5`,
/// …), joined by `+`. Syntax only: which combinations the app allows is the
/// WebView's check.
pub fn valid_binding(binding: &str) -> bool {
    let mut parts: Vec<&str> = binding.split('+').collect();
    let Some(key) = parts.pop() else {
        return false;
    };
    let mut last: Option<usize> = None;
    for m in parts {
        let Some(i) = SHORTCUT_MODS.iter().position(|x| *x == m) else {
            return false;
        };
        if last.is_some_and(|l| i <= l) {
            return false;
        }
        last = Some(i);
    }
    shortcut_key(key)
}

/// `shortcuts` from a saved file: entries that are not a string or `null`
/// are dropped (one notice each); a non-object is the defaults.
fn tolerant_shortcuts(
    saved: Option<&Value>,
    notices: &mut Vec<String>,
) -> BTreeMap<String, Option<String>> {
    match saved {
        None | Some(Value::Null) => BTreeMap::new(),
        Some(Value::Object(fields)) => fields
            .iter()
            .filter_map(|(action, v)| match v {
                Value::String(b) => Some((action.clone(), Some(b.clone()))),
                Value::Null => Some((action.clone(), None)),
                _ => {
                    notices.push(format!(
                        "shortcuts.{action} is not a key binding; using the default"
                    ));
                    None
                }
            })
            .collect(),
        Some(_) => {
            notices.push("shortcuts is not an object; using the default shortcuts".into());
            BTreeMap::new()
        }
    }
}

/// The agents a default may name (`/add`'s list).
fn known_agent(name: &str) -> bool {
    nanosb_commands::SUPPORTED_AGENTS.contains(&name)
}

/// A value `/add` can carry (no whitespace; the parser has no quoting).
fn one_token(v: &str) -> bool {
    !v.is_empty() && !v.chars().any(char::is_whitespace)
}

impl Settings {
    /// Reset every invalid value to its built-in default; one message per
    /// value reset (empty when everything was valid).
    pub fn sanitize(&mut self) -> Vec<String> {
        let mut out = Vec::new();
        let builtin = Settings::default();
        self.version = SETTINGS_VERSION;

        let d = &mut self.defaults;
        if let Some(agent) = &d.agent {
            if !known_agent(agent) {
                out.push(format!(
                    "defaults.agent '{agent}' is not a known agent; using the first agent"
                ));
                d.agent = None;
            }
        }
        d.models.retain(|agent, model| {
            let ok = known_agent(agent) && one_token(model);
            if !ok {
                out.push(format!(
                    "defaults.models: '{agent}' → '{model}' is not a valid default; using the agent's default"
                ));
            }
            ok
        });
        if let Some(c) = d.cpus {
            if !(1..=MAX_CPUS).contains(&c) {
                out.push(format!(
                    "defaults.cpus {c} is outside 1–{MAX_CPUS}; using each agent's default"
                ));
                d.cpus = None;
            }
        }
        if let Some(m) = d.memory_mb {
            if !(MIN_MEMORY_MB..=MAX_MEMORY_MB).contains(&m) {
                out.push(format!(
                    "defaults.memory_mb {m} is outside {MIN_MEMORY_MB}–{MAX_MEMORY_MB} MiB; using each agent's default"
                ));
                d.memory_mb = None;
            }
        }
        if let Some(t) = d.timeout_secs {
            if t == 0 || t > u64::from(u32::MAX) {
                out.push(format!(
                    "defaults.timeout_secs {t} is not a valid timeout; using no timeout"
                ));
                d.timeout_secs = None;
            }
        }
        if let Some(p) = &d.permissions {
            if p.parse::<sandbox::Permissions>().is_err() {
                out.push(format!(
                    "defaults.permissions '{p}' is not default, accept-edits or allow-all; using default"
                ));
                d.permissions = None;
            }
        }

        let mut seen = std::collections::BTreeSet::new();
        self.keys.custom.retain_mut(|k| {
            if let Err(why) = crate::keys::check_added_name(&k.name) {
                out.push(format!("keys.custom: {why}; the entry is ignored"));
                return false;
            }
            if !seen.insert(k.name.clone()) {
                out.push(format!(
                    "keys.custom: {} is listed twice; the second entry is ignored",
                    k.name
                ));
                return false;
            }
            k.agents.retain(|a| {
                let ok = known_agent(a);
                if !ok {
                    out.push(format!(
                        "keys.custom: {} names '{a}', which is not a known agent; it is ignored",
                        k.name
                    ));
                }
                ok
            });
            true
        });

        let mut seen = std::collections::BTreeSet::new();
        self.env.vars.retain_mut(|v| {
            if let Err(why) = crate::env_vars::check_name(&v.name) {
                out.push(format!("env.vars: {why}; the entry is ignored"));
                return false;
            }
            if !seen.insert(v.name.clone()) {
                out.push(format!(
                    "env.vars: {} is listed twice; the second entry is ignored",
                    v.name
                ));
                return false;
            }
            if v.secret && v.value.is_some() {
                // Never keep a secret's value in settings.json.
                out.push(format!(
                    "env.vars: {} is secret, so its value is not kept in settings.json",
                    v.name
                ));
                v.value = None;
            }
            if let Some(value) = &v.value {
                if let Err(why) = crate::env_vars::check_value(&v.name, value) {
                    out.push(format!("env.vars: {why}; the entry is ignored"));
                    return false;
                }
            }
            true
        });

        out.extend(crate::entry_store::sanitize(
            &mut self.env.entries,
            &mut self.secrets.entries,
        ));
        out.extend(crate::skill_store::sanitize(&mut self.skills.entries));
        out.extend(crate::skill_store::sanitize_catalogs(
            &mut self.skills.catalogs,
        ));
        out.extend(crate::artifact_store::sanitize(&mut self.artifacts.entries));
        out.extend(crate::mcp_store::sanitize(&mut self.mcp.entries));
        out.extend(crate::mcp_store::sanitize_catalogs(&mut self.mcp.catalogs));

        self.shortcuts.retain(|action, binding| {
            let ok = binding.as_deref().is_none_or(valid_binding);
            if !ok {
                out.push(format!(
                    "shortcuts.{action} '{}' is not a key binding (like Meta+Shift+KeyK); using the default",
                    binding.as_deref().unwrap_or_default()
                ));
            }
            ok
        });

        let t = &mut self.terminal;
        if !(FONT_SIZE_MIN..=FONT_SIZE_MAX).contains(&t.font_size) {
            out.push(format!(
                "terminal.font_size {} is outside {FONT_SIZE_MIN}–{FONT_SIZE_MAX} px; using {}",
                t.font_size, builtin.terminal.font_size
            ));
            t.font_size = builtin.terminal.font_size;
        }
        if !(SCROLLBACK_MIN..=SCROLLBACK_MAX).contains(&t.scrollback) {
            out.push(format!(
                "terminal.scrollback {} is outside {SCROLLBACK_MIN}–{SCROLLBACK_MAX} lines; using {}",
                t.scrollback, builtin.terminal.scrollback
            ));
            t.scrollback = builtin.terminal.scrollback;
        }
        out
    }
}

/// Deserialize a section field by field over its defaults: a field with a
/// wrong type keeps its default (one notice each); unknown fields are ignored.
fn lenient<T: Serialize + DeserializeOwned + Default>(
    name: &str,
    saved: Option<&Value>,
    notices: &mut Vec<String>,
) -> T {
    let Ok(Value::Object(mut base)) = serde_json::to_value(T::default()) else {
        return T::default();
    };
    match saved {
        None | Some(Value::Null) => {}
        Some(Value::Object(fields)) => {
            for (key, value) in fields {
                let mut trial = base.clone();
                trial.insert(key.clone(), value.clone());
                match serde_json::from_value::<T>(Value::Object(trial.clone())) {
                    Ok(_) => base = trial,
                    Err(e) => notices.push(format!(
                        "{name}.{key} is not valid ({e}); using the built-in value"
                    )),
                }
            }
        }
        Some(_) => notices.push(format!(
            "{name} is not an object; using the built-in values"
        )),
    }
    serde_json::from_value(Value::Object(base)).unwrap_or_default()
}

/// The top-level keys [`Settings`] reads itself.
const SECTION_KEYS: &[&str] = &[
    "version",
    "defaults",
    "keys",
    "env",
    "secrets",
    "skills",
    "artifacts",
    "mcp",
    "terminal",
    "appearance",
    "updates",
    "shortcuts",
];

/// Settings from a parsed `settings.json` value (lenient; see the module doc).
pub fn from_value(value: &Value) -> (Settings, Vec<String>) {
    let mut notices = Vec::new();
    let mut s = Settings {
        version: SETTINGS_VERSION,
        defaults: lenient("defaults", value.get("defaults"), &mut notices),
        keys: {
            let keys = tolerant_keys(value.get("keys"), &mut notices);
            lenient("keys", keys.as_ref(), &mut notices)
        },
        env: {
            let env = tolerant_env(value.get("env"), &mut notices);
            lenient("env", env.as_ref(), &mut notices)
        },
        secrets: {
            let secrets = tolerant_secrets(value.get("secrets"), &mut notices);
            lenient("secrets", secrets.as_ref(), &mut notices)
        },
        skills: {
            let skills = tolerant_skills(value.get("skills"), &mut notices);
            lenient("skills", skills.as_ref(), &mut notices)
        },
        artifacts: {
            let artifacts = tolerant_artifacts(value.get("artifacts"), &mut notices);
            lenient("artifacts", artifacts.as_ref(), &mut notices)
        },
        mcp: {
            let mcp = tolerant_mcp(value.get("mcp"), &mut notices);
            lenient("mcp", mcp.as_ref(), &mut notices)
        },
        terminal: lenient("terminal", value.get("terminal"), &mut notices),
        appearance: lenient("appearance", value.get("appearance"), &mut notices),
        updates: lenient("updates", value.get("updates"), &mut notices),
        shortcuts: tolerant_shortcuts(value.get("shortcuts"), &mut notices),
        extra: match value {
            Value::Object(fields) => fields
                .iter()
                .filter(|(k, _)| !SECTION_KEYS.contains(&k.as_str()))
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect(),
            _ => Map::new(),
        },
    };
    notices.extend(s.sanitize());
    (s, notices)
}

// ── Load / write ──────────────────────────────────────────────────────────

/// `$NANOSB_HOME/desktop/settings.json`.
pub fn settings_file(home: &Path) -> PathBuf {
    crate::persist::desktop_dir(home).join(SETTINGS_FILE)
}

fn backup_path(file: &Path) -> PathBuf {
    let mut name = file.as_os_str().to_owned();
    name.push(".bak");
    PathBuf::from(name)
}

/// Move an unusable file to `<file>.bak`; the notice says why and where.
fn set_aside(file: &Path, why: &str) -> String {
    let bak = backup_path(file);
    let moved = match std::fs::rename(file, &bak) {
        Ok(()) => format!("moved to {}", bak.display()),
        Err(e) => format!("could not be moved to {} ({e})", bak.display()),
    };
    format!(
        "{} {why}; using the built-in settings ({moved})",
        file.display()
    )
}

/// Read `file` (see the module doc for every fallback).
pub fn load(file: &Path) -> SettingsView {
    let defaults = |notice: Option<String>| SettingsView {
        settings: Settings::default(),
        notices: notice.into_iter().collect(),
        read_only: false,
        revision: 0,
    };
    // A linked data folder is never read through: the defaults, said at
    // launch, and nothing can be saved.
    if let Err(e) = crate::persist::refuse_linked_desktop(file) {
        return SettingsView {
            read_only: true,
            ..defaults(Some(e.to_string()))
        };
    }
    let bytes = match std::fs::read(file) {
        Ok(b) => b,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return defaults(None),
        Err(e) => return defaults(Some(set_aside(file, &format!("could not be read ({e})")))),
    };
    let value: Value = match serde_json::from_slice(&bytes) {
        Ok(v @ Value::Object(_)) => v,
        Ok(_) => return defaults(Some(set_aside(file, "is not a JSON object"))),
        Err(e) => return defaults(Some(set_aside(file, &format!("is not valid JSON ({e})")))),
    };
    let newer = match value.get("version").map(Value::as_u64) {
        None => None,
        Some(Some(v)) if v <= u64::from(SETTINGS_VERSION) => None,
        Some(Some(v)) => Some(v),
        Some(None) => return defaults(Some(set_aside(file, "has a version that is not a number"))),
    };
    let (settings, notices) = from_value(&value);
    let mut notices: Vec<String> = notices
        .into_iter()
        .map(|n| format!("settings.json: {n}"))
        .collect();
    if let Some(v) = newer {
        // Never set aside or overwrite what a newer app wrote: read the
        // values this app knows, and refuse to save.
        notices.insert(0, newer_message(v));
    }
    SettingsView {
        settings,
        notices,
        read_only: newer.is_some(),
        revision: 0,
    }
}

/// Why a file written by a newer app is read-only here.
fn newer_message(version: u64) -> String {
    format!(
        "Settings were saved by a newer Nanosandbox (settings.json version {version}; this app reads version {SETTINGS_VERSION}) — changes can't be saved here"
    )
}

/// Write `settings` to `file` atomically (mode 0600).
pub fn write_atomic(file: &Path, settings: &Settings) -> std::io::Result<()> {
    crate::persist::refuse_linked_desktop(file)?;
    let dir = file.parent().unwrap_or_else(|| Path::new("."));
    std::fs::create_dir_all(dir)?;
    let json = serde_json::to_vec_pretty(settings)?;
    let tmp = dir.join(format!(".{SETTINGS_FILE}.{}.tmp", std::process::id()));
    let result = (|| {
        let mut f = crate::fsio::create_private(&tmp)?;
        f.write_all(&json)?;
        f.sync_all()?;
        crate::fsio::rename_into_place(&tmp, file)?;
        crate::fsio::sync_dir(dir)
    })();
    if result.is_err() {
        // Best effort: the original error is what matters.
        std::fs::remove_file(&tmp).ok();
    }
    result
}

/// RFC 7386 JSON merge patch: objects merge, `null` removes (→ the field's
/// default), anything else replaces.
pub fn merge_patch(target: &mut Value, patch: &Value) {
    match patch {
        Value::Object(fields) => {
            if !target.is_object() {
                *target = Value::Object(Map::new());
            }
            if let Value::Object(t) = target {
                for (k, v) in fields {
                    if v.is_null() {
                        t.remove(k);
                    } else {
                        merge_patch(t.entry(k.clone()).or_insert(Value::Null), v);
                    }
                }
            }
        }
        other => *target = other.clone(),
    }
}

/// `current` with `patch` applied, strictly: a wrong type or an invalid
/// value is a `Conflict` naming it (nothing changes). `shortcuts` in a patch
/// replaces the whole map (`null` there means unbound, not "remove"); a
/// `shortcuts: null` resets every shortcut.
pub fn patched(current: &Settings, patch: &Value) -> Result<Settings, ApiError> {
    let conflict = |m: String| ApiError::new(ApiErrorCode::Conflict, m);
    let mut patch = patch.clone();
    let Some(fields) = patch.as_object_mut() else {
        return Err(conflict("a settings patch must be a JSON object".into()));
    };
    let shortcuts = fields.remove("shortcuts");
    let mut value = serde_json::to_value(current)
        .map_err(|e| ApiError::internal(format!("serialize settings: {e}")))?;
    merge_patch(&mut value, &patch);
    if let (Some(map), Value::Object(v)) = (shortcuts, &mut value) {
        if map.is_null() {
            v.remove("shortcuts");
        } else {
            v.insert("shortcuts".into(), map);
        }
    }
    let mut next: Settings =
        serde_json::from_value(value).map_err(|e| conflict(format!("invalid setting: {e}")))?;
    let problems = next.sanitize();
    if !problems.is_empty() {
        return Err(conflict(problems.join("; ")));
    }
    Ok(next)
}

/// `patch` for `settings_set`: added provider keys (`keys.custom`) change
/// only through `key_add` / `key_delete`, which keep the key resolver in
/// step, the earlier app-wide variables (`env.vars`) only through the
/// one-time move into the stores ([`crate::entry_migrate`]), store entries (`env.entries`, `secrets.entries`) only
/// through [`crate::entry_store`], which keep the secret store in step, and
/// skills (`skills.entries`) only through [`crate::skill_store`], which keeps
/// their content files in step, and MCP servers (`mcp.*`) only through
/// [`crate::mcp_store`], which keeps their secret values in step (and
/// `mcp.broker.port` only through [`crate::mcp_broker`]); a
/// generic patch that would change any of them is a `Conflict`.
pub fn generic_patch(current: &Settings, patch: &Value) -> Result<Value, ApiError> {
    let next = patched(current, patch)?;
    if next.keys.custom != current.keys.custom {
        return Err(ApiError::new(
            ApiErrorCode::Conflict,
            "added provider keys change through Add key / Delete (key_add / key_delete), not settings_set",
        ));
    }
    if next.env.vars != current.env.vars {
        return Err(ApiError::new(
            ApiErrorCode::Conflict,
            "env.vars is only read to move it into the Secrets and Environment stores, not changed by settings_set",
        ));
    }
    if next.env.entries != current.env.entries || next.secrets.entries != current.secrets.entries {
        return Err(ApiError::new(
            ApiErrorCode::Conflict,
            "store entries change through the Secrets and Environment pages, not settings_set",
        ));
    }
    if next.skills.entries != current.skills.entries
        || next.skills.catalogs != current.skills.catalogs
    {
        return Err(ApiError::new(
            ApiErrorCode::Conflict,
            "skills change through the Skills page, not settings_set",
        ));
    }
    if next.artifacts.entries != current.artifacts.entries {
        return Err(ApiError::new(
            ApiErrorCode::Conflict,
            "files change through the Artifacts page, not settings_set",
        ));
    }
    if next.mcp != current.mcp {
        return Err(ApiError::new(
            ApiErrorCode::Conflict,
            "MCP servers change through the MCP servers page, not settings_set",
        ));
    }
    Ok(patch.clone())
}

/// The app's settings: the file and the current value (managed state).
pub struct SettingsStore {
    file: PathBuf,
    current: Mutex<SettingsView>,
}

impl SettingsStore {
    /// Load `file` (see [`load`]).
    pub fn open(file: PathBuf) -> Self {
        let view = load(&file);
        for n in &view.notices {
            eprintln!("nanosb-desktop: warning: {n}");
        }
        Self {
            file,
            current: Mutex::new(view),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, SettingsView> {
        self.current.lock().unwrap_or_else(|p| p.into_inner())
    }

    pub fn view(&self) -> SettingsView {
        self.lock().clone()
    }

    pub fn get(&self) -> Settings {
        self.lock().settings.clone()
    }

    /// Read the settings in place, under the store's lock (no clone of the
    /// whole value): `f` must be quick.
    pub fn read<T>(&self, f: impl FnOnce(&Settings) -> T) -> T {
        f(&self.lock().settings)
    }

    /// The settings with their revision, read together.
    pub fn saved(&self) -> SavedSettings {
        let cur = self.lock();
        SavedSettings {
            revision: cur.revision,
            settings: cur.settings.clone(),
        }
    }

    /// Apply `patch`, write the file, and return the new settings. Load
    /// notices are cleared once the user saves (the file now holds valid
    /// values).
    pub fn update(&self, patch: &Value) -> Result<Settings, ApiError> {
        self.update_with(|_| Ok(patch.clone()))
    }

    /// Like [`Self::update`], with the patch built from the current settings
    /// under the store's lock (an atomic read-modify-write).
    pub fn update_with(
        &self,
        make_patch: impl FnOnce(&Settings) -> Result<Value, ApiError>,
    ) -> Result<Settings, ApiError> {
        let mut cur = self.lock();
        if cur.read_only {
            return Err(ApiError::new(
                ApiErrorCode::Conflict,
                format!(
                    "{} was saved by a newer Nanosandbox; this app can't save changes to it",
                    self.file.display()
                ),
            ));
        }
        let patch = make_patch(&cur.settings)?;
        let next = patched(&cur.settings, &patch)?;
        write_atomic(&self.file, &next).map_err(|e| {
            ApiError::internal(format!("could not save {}: {e}", self.file.display()))
        })?;
        cur.settings = next.clone();
        cur.notices.clear();
        cur.revision += 1;
        Ok(next)
    }
}

/// A workspace with no panes starts in the user's default layout.
pub fn apply_default_layout(ws: &mut PersistedWorkspace, layout: Layout) {
    if ws.panes.is_empty() {
        ws.layout = layout;
    }
}

#[cfg(test)]
#[path = "settings_store_tests.rs"]
mod tests;
