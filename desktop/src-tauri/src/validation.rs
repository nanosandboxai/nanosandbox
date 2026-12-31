//! The field rules of `desktop/src/validation.ts`, checked again here (the
//! backend never trusts the UI) with the same plain messages. Both sides run
//! the shared cases in `desktop/tests/validation-cases.json`. A message
//! reaching the UI from here is `"<Field>: <message>"` (the field shows the
//! bare message under itself).

use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::error::{ApiError, ApiErrorCode};

/// Sandbox / volume names: at most this many characters.
pub const NAME_MAX: usize = 63;
/// Branch names: at most this many characters.
pub const BRANCH_MAX: usize = 255;
/// Prompts and secret values: at most this many bytes.
pub const TEXT_MAX: usize = 32 * 1024;
/// The largest timeout (seconds) a request or the settings keep.
pub const TIMEOUT_MAX: u64 = u32::MAX as u64;

/// The host's CPUs and memory the vCPUs / memory fields are bounded by.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct HostLimits {
    /// `None`: unknown (only the lower bound applies).
    pub cpus: Option<u32>,
    /// Total RAM in GB, rounded down to a 0.5 step.
    pub memory_gb: Option<f64>,
}

impl HostLimits {
    /// The limits of this machine (`nanosb_host::capacity`).
    pub fn detect() -> Self {
        Self::from_capacity(&nanosb_host::capacity::HostCapacity::detect())
    }

    /// The limits for `cap` (the same rounding as the UI's `setHostLimits`).
    pub fn from_capacity(cap: &nanosb_host::capacity::HostCapacity) -> Self {
        Self {
            cpus: u32::try_from(cap.cpu_count).ok().filter(|&n| n > 0),
            memory_gb: cap
                .memory_total_bytes
                .filter(|&b| b > 0)
                .map(|b| (b as f64 / f64::from(1u32 << 30) * 2.0).floor() / 2.0),
        }
    }
}

/// `n` as the UI writes it (`toLocaleString("en-US")`): `1,000`, `0.5`.
pub(crate) fn fmt_num(n: f64) -> String {
    let text = format!("{}", (n * 1e6).round() / 1e6);
    let (int, frac) = text
        .split_once('.')
        .map_or((text.as_str(), None), |(i, f)| (i, Some(f)));
    let (sign, digits) = int.strip_prefix('-').map_or(("", int), |d| ("-", d));
    let mut grouped = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i) % 3 == 0 {
            grouped.push(',');
        }
        grouped.push(c);
    }
    match frac {
        Some(f) => format!("{sign}{grouped}.{f}"),
        None => format!("{sign}{grouped}"),
    }
}

/// The range / step part of the kit's `fieldProblem` for a number.
fn number_problem(
    n: f64,
    min: Option<f64>,
    max: Option<f64>,
    step: Option<f64>,
) -> Result<(), String> {
    match (min, max) {
        (Some(lo), Some(hi)) if n < lo || n > hi => {
            return Err(format!(
                "Use a value from {} to {}",
                fmt_num(lo),
                fmt_num(hi)
            ))
        }
        (Some(lo), _) if n < lo => return Err(format!("Use at least {}", fmt_num(lo))),
        (_, Some(hi)) if n > hi => return Err(format!("Use at most {}", fmt_num(hi))),
        _ => {}
    }
    if let Some(s) = step {
        let k = (n - min.unwrap_or(0.0)) / s;
        if ((k * 1e6).round() / 1e6).fract() != 0.0 {
            return Err(format!("Use steps of {}", fmt_num(s)));
        }
    }
    Ok(())
}

/// vCPUs: 1 … host CPUs.
pub fn cpus(v: u32, host: &HostLimits) -> Result<(), String> {
    number_problem(f64::from(v), Some(1.0), host.cpus.map(f64::from), None)
}

/// Memory: 0.5 … host RAM GB in 0.5 GB steps (`mb` in MiB).
pub fn memory_mb(mb: u32, host: &HostLimits) -> Result<(), String> {
    number_problem(f64::from(mb) / 1024.0, Some(0.5), host.memory_gb, Some(0.5))
}

/// Timeout: 1 … [`TIMEOUT_MAX`] seconds.
pub fn timeout_secs(v: u64) -> Result<(), String> {
    number_problem(v as f64, Some(1.0), Some(TIMEOUT_MAX as f64), None)
}

/// Terminal scrollback lines.
pub fn scrollback(v: u32) -> Result<(), String> {
    use crate::settings_store::{SCROLLBACK_MAX, SCROLLBACK_MIN};
    number_problem(
        f64::from(v),
        Some(f64::from(SCROLLBACK_MIN)),
        Some(f64::from(SCROLLBACK_MAX)),
        None,
    )
}

/// The size (GB) of a shared volume's disk: the runtime takes at most 1 TB.
pub fn volume_size_gb(v: u32) -> Result<(), String> {
    number_problem(f64::from(v), Some(1.0), Some(1024.0), None)
}

/// At most `max` characters (the kit's `maxlength`, UTF-16 units there; the
/// values here are ASCII by the time it matters).
fn max_chars(v: &str, max: usize) -> Result<(), String> {
    if v.encode_utf16().count() > max {
        return Err(format!("Use at most {max} characters"));
    }
    Ok(())
}

/// Sandbox / volume name (`name` kind): `[A-Za-z0-9._-]`, 1–63, not `.` / `..`,
/// starting with a letter or digit.
pub fn name(v: &str) -> Result<(), String> {
    if !v
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
    {
        return Err("Letters, digits, . _ - only".into());
    }
    max_chars(v, NAME_MAX)?;
    if v == "." || v == ".." {
        return Err("Can't be . or ..".into());
    }
    if v.starts_with(['.', '_', '-']) {
        return Err("Start with a letter or digit".into());
    }
    Ok(())
}

/// A secret's or a key's value: at most 32 KiB, no NUL (never repeats it).
pub fn secret_value(v: &str) -> Result<(), String> {
    if v.len() > TEXT_MAX {
        return Err("The value is longer than 32 KiB".into());
    }
    if v.contains('\0') {
        return Err("The value contains a NUL character".into());
    }
    Ok(())
}

/// A branch: the `git check-ref-format` subset the UI checks.
pub fn branch(v: &str) -> Result<(), String> {
    if v.chars()
        .any(|c| c.is_whitespace() || c.is_control() || "~^:?*[\\".contains(c))
    {
        return Err("No spaces or ~ ^ : ? * [ \\".into());
    }
    max_chars(v, BRANCH_MAX)?;
    let fail = |m: &str| Err(m.to_string());
    if v.is_empty() {
        return Ok(());
    }
    if v == "@" {
        return fail("Can't be @");
    }
    if v.starts_with('-') {
        return fail("Can't start with -");
    }
    if v.starts_with('/') || v.ends_with('/') || v.contains("//") {
        return fail("No empty parts (a leading, trailing or double /)");
    }
    if v.contains("..") {
        return fail("Can't contain ..");
    }
    if v.contains("@{") {
        return fail("Can't contain @{");
    }
    if v.split('/')
        .any(|p| p.starts_with('.') || p.ends_with(".lock"))
    {
        return fail("A part can't start with . or end with .lock");
    }
    if v.ends_with('.') {
        return fail("Can't end with .");
    }
    Ok(())
}

/// A model's length limit.
pub const MODEL_MAX: usize = 128;
/// An environment key passed by name (`--use-env`): length limit.
pub const ENV_KEY_MAX: usize = 128;

/// A model as written: at most 128 characters, no spaces or control
/// characters. Any such model is accepted, also one missing from the
/// agent's list (the catalog lags new models; the TUI takes any model).
pub fn model(v: &str) -> Result<(), String> {
    max_chars(v, MODEL_MAX)?;
    if v.chars().any(char::is_whitespace) {
        return Err("No spaces".into());
    }
    if v.chars().any(char::is_control) {
        return Err("No control characters".into());
    }
    Ok(())
}

/// An environment key passed by name (`--use-env`, the `env-name` kind).
pub fn env_key(v: &str) -> Result<(), String> {
    if !v.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
        return Err("Letters, digits and _ only".into());
    }
    if v.starts_with(|c: char| c.is_ascii_digit()) {
        return Err("Start with a letter or _".into());
    }
    max_chars(v, ENV_KEY_MAX)
}

/// What the kit says for an empty field that must be filled in
/// (`required`).
pub const REQUIRED: &str = "Fill in this field.";

/// A store entry's Name (Secrets, Environment; `RULES.entryName`,
/// `entryNameError`): filled in, at most
/// [`crate::entry_store::ENTRY_NAME_MAX`] characters, not blank, no space
/// at the start or end, no control characters. Unique in its store is
/// checked by the store.
pub fn entry_name(v: &str) -> Result<(), String> {
    if v.is_empty() {
        return Err(REQUIRED.into());
    }
    max_chars(v, crate::entry_store::ENTRY_NAME_MAX)?;
    if v.trim().is_empty() {
        return Err("Type a name".into());
    }
    if v.trim() != v {
        return Err("No spaces at the start or end".into());
    }
    if v.chars().any(char::is_control) {
        return Err("No control characters".into());
    }
    Ok(())
}

/// A store entry's Variable (`RULES.entryVariable`): filled in, an
/// environment key ([`env_key`]) and not reserved
/// ([`crate::keys::RESERVED_NAMES`]). Accepts exactly what
/// [`crate::env_vars::check_name`] accepts.
pub fn entry_variable(v: &str) -> Result<(), String> {
    if v.is_empty() {
        return Err(REQUIRED.into());
    }
    env_key(v)?;
    let reserved = crate::keys::RESERVED_NAMES
        .iter()
        .any(|r| match r.strip_suffix('*') {
            Some(prefix) => v.starts_with(prefix),
            None => v == *r,
        });
    if reserved {
        return Err(format!("{v} is reserved for the sandbox or the runtime"));
    }
    Ok(())
}

/// A skill's name: at most this many characters.
pub const SKILL_NAME_MAX: usize = 64;

/// A skill's Name (`RULES.skillName`, `skillNameError`): filled in, at most
/// [`SKILL_NAME_MAX`] characters, lowercase letters, digits and `-`,
/// starting with a letter or digit (`^[a-z0-9][a-z0-9-]{0,63}$`: it becomes
/// a folder name in the guest). Unique in the store is checked by the store.
pub fn skill_name(v: &str) -> Result<(), String> {
    if v.is_empty() {
        return Err(REQUIRED.into());
    }
    max_chars(v, SKILL_NAME_MAX)?;
    if !v
        .chars()
        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
    {
        return Err("Lowercase letters, digits and - only".into());
    }
    if v.starts_with('-') {
        return Err("Start with a letter or digit".into());
    }
    Ok(())
}

/// A library file's name: at most this many bytes (a file system keeps 255,
/// and a second one of the name gets a number).
pub const ARTIFACT_NAME_MAX: usize = 200;

/// A library file's Name (`RULES.artifactName`, `artifactNameError`): filled
/// in, one plain file name (no `/`, not `.` or `..`, no control characters)
/// of at most [`ARTIFACT_NAME_MAX`] bytes. Unique is checked by the library.
pub fn artifact_name(v: &str) -> Result<(), String> {
    if v.is_empty() {
        return Err(REQUIRED.into());
    }
    if v.contains('/') || v == "." || v == ".." {
        return Err("Use a file name without a folder".into());
    }
    if v.chars().any(|c| c < ' ' || c == '\u{7f}') {
        return Err("Use a name without line breaks or control characters".into());
    }
    if v.len() > ARTIFACT_NAME_MAX {
        return Err("Use a shorter name".into());
    }
    Ok(())
}

/// A skill catalog's name: at most this many characters.
pub const CATALOG_NAME_MAX: usize = 64;

/// A skill catalog's Name (`RULES.catalogName`): filled in, at most
/// [`CATALOG_NAME_MAX`] characters. Unique among the catalogs (any case) is
/// checked by the store.
pub fn catalog_name(v: &str) -> Result<(), String> {
    if v.is_empty() {
        return Err(REQUIRED.into());
    }
    max_chars(v, CATALOG_NAME_MAX)
}

/// What a catalog URL that is not `https://` (or `http://` on this
/// computer) is told.
pub const CATALOG_URL_RULE: &str = "Use an https:// address (http:// only for localhost)";

/// A skill catalog's URL (`RULES.catalogUrl`, `catalogUrlError`; the kit's
/// `url` kind first: no spaces, `http(s)://` and a host): `https://` with
/// any host, or `http://` only to `localhost` / `127.0.0.1` (any port).
pub fn catalog_url(v: &str) -> Result<(), String> {
    if v.is_empty() {
        return Err(REQUIRED.into());
    }
    if v.chars().any(char::is_whitespace) {
        return Err("No spaces".into());
    }
    let (secure, rest) = match (v.strip_prefix("https://"), v.strip_prefix("http://")) {
        (Some(r), _) => (true, r),
        (None, Some(r)) => (false, r),
        (None, None) => return Err("Enter a full URL (https://…)".into()),
    };
    if rest.is_empty() || rest.starts_with('/') {
        return Err("Enter a full URL (https://…)".into());
    }
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    let ok = if secure {
        !authority.is_empty()
    } else {
        let (host, port) = match authority.rsplit_once(':') {
            Some((h, p)) => (h, Some(p)),
            None => (authority, None),
        };
        (host.eq_ignore_ascii_case("localhost") || host == "127.0.0.1")
            && port.is_none_or(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()))
    };
    if ok {
        Ok(())
    } else {
        Err(CATALOG_URL_RULE.into())
    }
}

/// An MCP server's name: at most this many characters.
pub const MCP_NAME_MAX: usize = 64;

/// An MCP server's Name (`RULES.mcpName`, `mcpNameError`): filled in, at
/// most [`MCP_NAME_MAX`] characters, letters, digits, `-` and `_`, starting
/// with a letter or digit. It becomes a key in every agent's config (a bare
/// TOML key in Codex's `[mcp_servers.<name>]`). Unique in the store is
/// checked by the store.
pub fn mcp_name(v: &str) -> Result<(), String> {
    if v.is_empty() {
        return Err(REQUIRED.into());
    }
    max_chars(v, MCP_NAME_MAX)?;
    if !v
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    {
        return Err("Letters, digits, - and _ only".into());
    }
    if v.starts_with(['-', '_']) {
        return Err("Start with a letter or digit".into());
    }
    Ok(())
}

/// A remote MCP server's URL (`RULES.mcpUrl`; the kit's `url` kind): filled
/// in, no spaces, `http://` or `https://` with a host. Any host: the agent
/// in the guest connects to it, not the app.
pub fn mcp_url(v: &str) -> Result<(), String> {
    if v.is_empty() {
        return Err(REQUIRED.into());
    }
    if v.chars().any(char::is_whitespace) {
        return Err("No spaces".into());
    }
    let rest = v
        .strip_prefix("https://")
        .or_else(|| v.strip_prefix("http://"))
        .ok_or_else(|| "Enter a full URL (https://…)".to_string())?;
    if rest.is_empty() || rest.starts_with('/') {
        return Err("Enter a full URL (https://…)".into());
    }
    Ok(())
}

/// An HTTP header name for a remote MCP server (`RULES.mcpHeader`,
/// `mcpHeaderError`): filled in, at most 128 characters, letters, digits
/// and `-`.
pub fn mcp_header(v: &str) -> Result<(), String> {
    if v.is_empty() {
        return Err(REQUIRED.into());
    }
    max_chars(v, 128)?;
    if !v.chars().all(|c| c.is_ascii_alphanumeric() || c == '-') {
        return Err("Letters, digits and - only".into());
    }
    Ok(())
}

/// A headless prompt: not blank, at most 32 KiB.
pub fn prompt(v: &str) -> Result<(), String> {
    if v.trim().is_empty() {
        return Err("Type the task for the agent".into());
    }
    if v.len() > TEXT_MAX {
        return Err("The prompt is longer than 32 KiB".into());
    }
    Ok(())
}

/// A permission level (`/add --permissions`, the sheet's select).
pub fn permissions(v: &str) -> Result<(), String> {
    v.parse::<sandbox::Permissions>()
        .map(|_| ())
        .map_err(|_| "Use default, accept-edits or allow-all".into())
}

/// A Git address's length limit.
pub const GIT_ADDRESS_MAX: usize = 2000;
/// The message for anything but an https or ssh address.
pub const GIT_ADDRESS_FULL: &str = "Use an address like https://… or git@host:owner/repo";

/// The address of a Git repository to copy (`RULES.gitAddress`): `https://…`,
/// `ssh://…` or git's short form `[user@]host:path`. Nothing secret in it: git
/// keeps the address in the copy. Other kinds can start programs, or are
/// folders, which are added as such.
pub fn git_address(v: &str) -> Result<(), String> {
    let v = v.trim();
    let fail = |m: &str| Err(m.to_string());
    if v.is_empty() {
        return fail(REQUIRED);
    }
    if v.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return fail("No spaces");
    }
    max_chars(v, GIT_ADDRESS_MAX)?;
    if v.starts_with("http://") {
        return fail("Use https:// instead of http://");
    }
    let (user, host, path) = match v.split_once("://") {
        Some(("https" | "ssh", rest)) => {
            let Some((at, path)) = rest.split_once('/') else {
                return fail(GIT_ADDRESS_FULL);
            };
            let (user, host) = at.rsplit_once('@').map_or(("", at), |(u, h)| (u, h));
            let (host, port) = host.split_once(':').unwrap_or((host, "1"));
            if port.is_empty() || !port.bytes().all(|b| b.is_ascii_digit()) {
                return fail(GIT_ADDRESS_FULL);
            }
            (user, host, path)
        }
        Some(_) => return fail(GIT_ADDRESS_FULL),
        None => {
            let Some((at, path)) = v.split_once(':') else {
                return fail(GIT_ADDRESS_FULL);
            };
            let (user, host) = at.rsplit_once('@').map_or(("", at), |(u, h)| (u, h));
            // (One letter is a Windows drive; `ext::…` runs a program.)
            if host.len() < 2 || path.starts_with(':') {
                return fail(GIT_ADDRESS_FULL);
            }
            (user, host, path)
        }
    };
    let token = ["ghp_", "gho_", "ghu_", "ghs_", "github_pat_", "glpat-"];
    if user.contains(':') || token.iter().any(|t| user.starts_with(t)) {
        return fail("Leave the password or token out: the app uses this computer's Git sign-in");
    }
    let plain = |s: &str, more: &str| {
        !s.starts_with('-')
            && s.chars()
                .all(|c| c.is_ascii_alphanumeric() || more.contains(c))
    };
    if host.is_empty() || !plain(host, ".-") || !plain(user, ".-_+%") {
        return fail(GIT_ADDRESS_FULL);
    }
    if path.contains(['?', '#', '\\']) || path.starts_with('-') {
        return fail("Use the repository's address, without ? or #");
    }
    if path.trim_matches('/').is_empty() {
        return fail(GIT_ADDRESS_FULL);
    }
    Ok(())
}

/// A project path as typed, for this platform ([`project_path_for`]).
pub fn project_path(v: &str) -> Result<(), String> {
    project_path_for(v, cfg!(windows))
}

/// The message for a path that is not a full one on macOS / Linux.
pub const PROJECT_NOT_FULL: &str = "Use a full path (starting with / or ~)";
/// The message for a path that is not a full one on Windows.
pub const PROJECT_NOT_FULL_WINDOWS: &str =
    "Use a full path (starting with a drive letter, \\\\ or ~)";

/// A project path as typed: on macOS / Linux full (`/…`, `~` or `~/…`); on
/// Windows (`windows`) a drive (`C:\…`, `C:/…`), a UNC share
/// (`\\server\share…`) or the home folder (`~`, `~\…`, `~/…`).
pub fn project_path_for(v: &str, windows: bool) -> Result<(), String> {
    let home = v == "~" || v.starts_with("~/");
    if windows {
        if home || is_windows_full_path(v) {
            Ok(())
        } else {
            Err(PROJECT_NOT_FULL_WINDOWS.into())
        }
    } else if home || v.starts_with('/') {
        Ok(())
    } else {
        Err(PROJECT_NOT_FULL.into())
    }
}

/// A full Windows path as typed: a drive (`C:\` or `C:/`), a UNC share
/// (`\\server\share`) or the home folder (`~\…`), like the UI's rule.
pub fn is_windows_full_path(v: &str) -> bool {
    let b = v.as_bytes();
    let drive =
        b.len() >= 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && matches!(b[2], b'\\' | b'/');
    drive || v.starts_with("\\\\") || v.starts_with("~\\")
}

/// A project path that is not a folder (missing, or a file).
pub const PROJECT_MISSING: &str = "No folder at this path";
/// The home folder itself as a project.
pub const PROJECT_HOME: &str =
    "Choose a project folder inside your home folder, not the home folder itself";
/// A project folder the app cannot list.
pub const PROJECT_UNREADABLE: &str = "Can't read this folder";
/// A sandbox's own clone (under a clones folder) as a project.
pub const PROJECT_CLONE: &str =
    "This folder is a sandbox's working copy — choose the original project";
/// A Git repo request for a folder with no git repository.
pub const PROJECT_NOT_GIT: &str = "This folder isn't a git repository — choose Folder";

/// A project folder (already `~`-expanded): an existing folder
/// ([`PROJECT_MISSING`]), not the home folder itself ([`PROJECT_HOME`]), not
/// a sandbox's clone, i.e. under one of `clone_roots` or an older
/// `.nanosb/worktrees` folder ([`PROJECT_CLONE`]), and readable
/// ([`PROJECT_UNREADABLE`]).
pub fn project_folder(
    p: &Path,
    home: Option<&Path>,
    clone_roots: &[PathBuf],
) -> Result<(), String> {
    if !p.is_dir() {
        return Err(PROJECT_MISSING.into());
    }
    let canon = p
        .canonicalize()
        .map_err(|_| PROJECT_UNREADABLE.to_string())?;
    if home.and_then(|h| h.canonicalize().ok()).as_ref() == Some(&canon) {
        return Err(PROJECT_HOME.into());
    }
    let in_clones = clone_roots
        .iter()
        .filter_map(|r| r.canonicalize().ok())
        .any(|r| canon.starts_with(r));
    let parts: Vec<_> = canon.components().map(|c| c.as_os_str()).collect();
    let old_clone = parts
        .windows(2)
        .any(|w| w[0] == ".nanosb" && w[1] == "worktrees");
    if in_clones || old_clone {
        return Err(PROJECT_CLONE.into());
    }
    if std::fs::read_dir(&canon).is_err() {
        return Err(PROJECT_UNREADABLE.into());
    }
    Ok(())
}

/// [`project_folder`] against this machine's home folder and clones
/// folders (`sandbox::project::clones_roots`).
pub fn project_dir(p: &Path) -> Result<(), String> {
    let home = crate::fsio::home_var().map(PathBuf::from);
    project_folder(p, home.as_deref(), &sandbox::project::clones_roots())
}

/// `"<field>: <message>"` as a `Conflict`.
pub fn field_error(field: &str, r: Result<(), String>) -> Result<(), ApiError> {
    r.map_err(|m| ApiError::new(ApiErrorCode::Conflict, format!("{field}: {m}")))
}

/// The values of a `settings_set` patch the UI checks, checked again
/// against `host` (other fields are checked by the store's sanitize).
pub fn check_settings_patch(patch: &Value, host: &HostLimits) -> Result<(), ApiError> {
    let num = |section: &str, key: &str| {
        patch
            .get(section)
            .and_then(|s| s.get(key))
            .and_then(Value::as_u64)
    };
    if let Some(v) = num("defaults", "cpus") {
        // A count past u32 is past any host: checked as the largest one.
        field_error("vCPUs", cpus(u32::try_from(v).unwrap_or(u32::MAX), host))?;
    }
    if let Some(v) = num("defaults", "memory_mb") {
        field_error(
            "Memory",
            memory_mb(u32::try_from(v).unwrap_or(u32::MAX), host),
        )?;
    }
    if let Some(v) = num("defaults", "timeout_secs") {
        field_error("Timeout", timeout_secs(v))?;
    }
    if let Some(v) = num("terminal", "scrollback") {
        field_error(
            "Scrollback",
            scrollback(u32::try_from(v).unwrap_or(u32::MAX)),
        )?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `desktop/tests/validation-cases.json`: what the UI's table answers.
    const CASES: &str = include_str!("../../tests/validation-cases.json");

    fn host() -> HostLimits {
        HostLimits {
            cpus: Some(10),
            memory_gb: Some(24.0),
        }
    }

    /// The Rust check for a fixture case, or `None` when the value cannot
    /// reach Rust as typed (letters in a number field: the UI blocks them;
    /// blank: an absent value).
    fn check(field: &str, value: &str) -> Option<Result<(), String>> {
        let h = host();
        Some(match field {
            "cpus" => cpus(value.parse().ok()?, &h),
            "memory_gb" => {
                let gb: f64 = value.parse().ok()?;
                memory_mb((gb * 1024.0).round() as u32, &h)
            }
            "timeout" => timeout_secs(value.parse().ok()?),
            "scrollback" => scrollback(value.parse().ok()?),
            "volume_size_gb" => volume_size_gb(value.parse().ok()?),
            "name" => name(value),
            "branch" => branch(value),
            "git_address" => git_address(value),
            "model" => model(value),
            "env_key" => env_key(value),
            "prompt" => prompt(value),
            "secret_value" => secret_value(value),
            "project" => project_path_for(value, false),
            "project_windows" => project_path_for(value, true),
            "entry_name" => entry_name(value),
            "entry_variable" => entry_variable(value),
            "skill_name" => skill_name(value),
            "artifact_name" => artifact_name(value),
            "catalog_name" => catalog_name(value),
            "catalog_url" => catalog_url(value),
            "mcp_name" => mcp_name(value),
            "mcp_url" => mcp_url(value),
            "mcp_header" => mcp_header(value),
            other => panic!("no Rust rule for {other}"),
        })
    }

    #[test]
    fn the_shared_cases_get_the_uis_messages() {
        let doc: Value = serde_json::from_str(CASES).expect("validation-cases.json");
        let mut checked = 0;
        for c in doc["cases"].as_array().expect("cases") {
            let field = c["field"].as_str().expect("field");
            let mut value = c["value"].as_str().expect("value").to_string();
            if let Some(n) = c.get("repeat").and_then(Value::as_u64) {
                value = value.repeat(n as usize);
            }
            let want = c["error"].as_str().expect("error");
            let Some(got) = check(field, &value) else {
                continue;
            };
            assert_eq!(
                got.err().unwrap_or_default(),
                want,
                "{field} {:.24?}",
                value
            );
            checked += 1;
        }
        assert!(checked > 40, "only {checked} cases reached Rust");
    }

    #[test]
    fn numbers_are_written_like_the_ui() {
        assert_eq!(fmt_num(1000.0), "1,000");
        assert_eq!(fmt_num(4294967295.0), "4,294,967,295");
        assert_eq!(fmt_num(0.5), "0.5");
        assert_eq!(fmt_num(24.0), "24");
        assert_eq!(fmt_num(100.0), "100");
    }

    #[test]
    fn host_limits_round_memory_down_to_half_a_gb() {
        let cap = nanosb_host::capacity::HostCapacity {
            cpu_count: 8,
            memory_total_bytes: Some((24.4 * f64::from(1u32 << 30)) as u64),
            memory_available_bytes: None,
            disk_free_bytes: None,
        };
        assert_eq!(
            HostLimits::from_capacity(&cap),
            HostLimits {
                cpus: Some(8),
                memory_gb: Some(24.0)
            }
        );
    }

    #[test]
    fn a_settings_patch_is_checked_against_the_host() {
        let h = host();
        let err = |p: Value| check_settings_patch(&p, &h).unwrap_err().message;
        assert_eq!(
            err(serde_json::json!({"defaults": {"cpus": 0}})),
            "vCPUs: Use a value from 1 to 10"
        );
        assert_eq!(
            err(serde_json::json!({"defaults": {"cpus": 99}})),
            "vCPUs: Use a value from 1 to 10"
        );
        assert_eq!(
            err(serde_json::json!({"defaults": {"memory_mb": 1280}})),
            "Memory: Use steps of 0.5"
        );
        assert_eq!(
            err(serde_json::json!({"terminal": {"scrollback": 500}})),
            "Scrollback: Use a value from 1,000 to 100,000"
        );
        assert_eq!(
            err(serde_json::json!({"defaults": {"timeout_secs": 0}})),
            "Timeout: Use a value from 1 to 4,294,967,295"
        );
        // Nulls reset to the default; other sections are not this check's.
        assert!(check_settings_patch(&serde_json::json!({"defaults": {"cpus": null, "memory_mb": 4096}, "appearance": {"theme": "light"}}), &h).is_ok());
    }

    #[test]
    fn a_project_is_not_home_a_clone_or_unreadable() {
        let home = tempfile::tempdir().expect("tempdir");
        let clones = home.path().join(".nanosandbox/clones");
        let clone = clones.join("0123456789abcdef/claude-1");
        std::fs::create_dir_all(&clone).expect("mkdir");
        let app = home.path().join("app");
        std::fs::create_dir_all(&app).expect("mkdir");
        let roots = [clones.clone()];
        let check = |p: &Path| project_folder(p, Some(home.path()), &roots);
        assert!(check(&app).is_ok());
        assert_eq!(check(home.path()).unwrap_err(), PROJECT_HOME);
        assert_eq!(check(&clone).unwrap_err(), PROJECT_CLONE);
        assert_eq!(check(&clones).unwrap_err(), PROJECT_CLONE);
        let old = app.join(".nanosb/worktrees/abc");
        std::fs::create_dir_all(&old).expect("mkdir");
        assert_eq!(check(&old).unwrap_err(), PROJECT_CLONE);
        let file = app.join("README");
        std::fs::write(&file, "x").expect("write");
        assert_eq!(check(&file).unwrap_err(), PROJECT_MISSING);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let locked = home.path().join("locked");
            std::fs::create_dir_all(&locked).expect("mkdir");
            std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o000))
                .expect("chmod");
            // root reads any folder: only checked when the mode holds.
            if std::fs::read_dir(&locked).is_err() {
                assert_eq!(check(&locked).unwrap_err(), PROJECT_UNREADABLE);
            }
            std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o755))
                .expect("chmod");
        }
    }

    #[test]
    fn a_project_must_be_an_existing_folder() {
        let dir = tempfile::tempdir().expect("tempdir");
        assert!(project_dir(dir.path()).is_ok());
        let file = dir.path().join("f");
        std::fs::write(&file, "x").expect("write");
        assert_eq!(project_dir(&file).unwrap_err(), "No folder at this path");
        assert_eq!(
            project_dir(&dir.path().join("missing")).unwrap_err(),
            "No folder at this path"
        );
    }
}
