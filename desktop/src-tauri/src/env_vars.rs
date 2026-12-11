//! Environment variables a sandbox starts with, besides its provider keys:
//! app-wide ones (Settings → Environment) and each sandbox's own.
//!
//! **Precedence** (later wins), as [`crate::new_agent::agent_env`] merges them:
//! app-wide variables → provider keys (the key resolver's order) → the
//! sandbox's env file → the sandbox's own variables → `--use-env` picks.
//!
//! **Storage.** App-wide variables are `settings.json` `env.vars` (name,
//! `secret`, and the value only when it is not secret). Each sandbox's own
//! are `$NANOSB_HOME/desktop/sandbox-env/<sandbox>.json` ([`SandboxEnvFile`]:
//! the same rows, its env file path, the request it was created from and
//! whether it changed since), written atomically, mode 0600. A secret's
//! value lives only in the app's encrypted secret store
//! ([`crate::keys::SecretStore`], [`crate::vault`]): account `env:<NAME>` for
//! an app-wide variable, `sandbox:<sandbox>:<NAME>` for a sandbox's own. No
//! DTO carries a secret value, nothing logs one, and no plain file holds one. A sandbox's file
//! and secret-store entries are deleted with the sandbox (`/kill`, `/destroy`,
//! Remove, prune, `/gc`).
//!
//! **Changes to a running sandbox** are saved and applied by recreating it
//! (`sandbox_recreate`): the runtime's `restart` re-boots the stored
//! config, which has no way to take a new environment.

use std::collections::{BTreeMap, BTreeSet};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::error::{ApiError, ApiErrorCode};
use crate::keys::{SecretStore, RESERVED_NAMES};
use crate::new_agent::NewAgentReq;
use crate::settings_store::{EnvEntry, SettingsStore};

/// The longest variable name.
pub const NAME_MAX: usize = 128;
/// The largest value (bytes).
pub const VALUE_MAX: usize = 32 * 1024;
/// The largest `.env` file the import reads (bytes).
pub const IMPORT_MAX: u64 = 256 * 1024;
/// The per-sandbox files' directory under `$NANOSB_HOME/desktop`.
pub const SANDBOX_ENV_DIR: &str = "sandbox-env";
/// The per-sandbox file's schema version.
pub const SANDBOX_ENV_VERSION: u32 = 1;
/// What the editor says after a per-sandbox change.
pub const APPLIES_ON_RECREATE: &str = "Saved. Applies when you recreate the sandbox.";

fn conflict(msg: impl Into<String>) -> ApiError {
    ApiError::new(ApiErrorCode::Conflict, msg)
}

// ── Names and values ──────────────────────────────────────────────────────

/// `^[A-Za-z_][A-Za-z0-9_]{0,127}$`, and not reserved ([`RESERVED_NAMES`]).
pub fn check_name(name: &str) -> Result<(), String> {
    let mut chars = name.chars();
    let first_ok = chars
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == '_');
    let rest_ok = chars.all(|c| c.is_ascii_alphanumeric() || c == '_');
    if !(first_ok && rest_ok && name.len() <= NAME_MAX) {
        return Err(format!(
            "'{name}' is not a valid variable name: use up to {NAME_MAX} letters, digits and _, not starting with a digit"
        ));
    }
    let reserved = RESERVED_NAMES.iter().any(|r| match r.strip_suffix('*') {
        Some(prefix) => name.starts_with(prefix),
        None => name == *r,
    });
    if reserved {
        return Err(format!(
            "{name} is reserved for the sandbox or the runtime; choose another name"
        ));
    }
    Ok(())
}

/// At most [`VALUE_MAX`] bytes, no NUL. The message names the variable,
/// never the value.
pub fn check_value(name: &str, value: &str) -> Result<(), String> {
    if value.len() > VALUE_MAX {
        return Err(format!(
            "the value of {name} is longer than {} KiB",
            VALUE_MAX / 1024
        ));
    }
    if value.contains('\0') {
        return Err(format!("the value of {name} contains a NUL character"));
    }
    Ok(())
}

/// Whether a name looks like it holds a secret (the import's default).
pub fn looks_secret(name: &str) -> bool {
    let n = name.to_ascii_uppercase();
    [
        "KEY",
        "TOKEN",
        "SECRET",
        "PASS",
        "PWD",
        "CREDENTIAL",
        "AUTH",
        "PRIVATE",
    ]
    .iter()
    .any(|w| n.contains(w))
}

/// The secret store account of an app-wide variable's value.
pub fn app_account(name: &str) -> String {
    format!("env:{name}")
}

/// The secret store account of a sandbox's own variable's value.
pub fn sandbox_account(sandbox: &str, name: &str) -> String {
    format!("sandbox:{sandbox}:{name}")
}

// ── Input (UI → Rust only) ────────────────────────────────────────────────

/// A variable as the UI sends it (New sandbox, Add variable). A secret's
/// value only ever travels this way: serializing an `EnvInput` (or a
/// [`NewAgentReq`] holding one) drops a secret's value, and `Debug` never
/// prints a value.
#[derive(Clone, Default, PartialEq, Eq, Deserialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct EnvInput {
    pub name: String,
    /// The value (required for a new variable; `null` on an edit keeps the
    /// stored one).
    pub value: Option<String>,
    pub secret: bool,
}

impl Serialize for EnvInput {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeStruct;
        let mut st = s.serialize_struct("EnvInput", 3)?;
        st.serialize_field("name", &self.name)?;
        st.serialize_field(
            "value",
            &if self.secret {
                None
            } else {
                self.value.as_deref()
            },
        )?;
        st.serialize_field("secret", &self.secret)?;
        st.end()
    }
}

impl std::fmt::Debug for EnvInput {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("EnvInput")
            .field("name", &self.name)
            .field("value", &self.value.as_ref().map(|_| "<redacted>"))
            .field("secret", &self.secret)
            .finish()
    }
}

/// `inputs` as `(name, value)` pairs, checked: valid names, each given once,
/// valid values, and a value for every row.
pub fn inputs_layer(inputs: &[EnvInput]) -> Result<Vec<(String, String)>, String> {
    let mut seen = BTreeSet::new();
    inputs
        .iter()
        .map(|i| {
            check_name(&i.name)?;
            if !seen.insert(i.name.as_str()) {
                return Err(format!("{} is set twice", i.name));
            }
            let value = i
                .value
                .clone()
                .ok_or_else(|| format!("type a value for {}", i.name))?;
            check_value(&i.name, &value)?;
            Ok((i.name.clone(), value))
        })
        .collect()
}

// ── DTOs (names, non-secret values and the secret flag only) ──────────────

/// Where a variable a sandbox gets comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub enum EnvSource {
    /// Settings → Environment (every new sandbox).
    App,
    /// The sandbox's env file (names only; the values stay in the file).
    File,
    /// The sandbox's own variables.
    Sandbox,
}

/// One variable as the UI sees it. `value` is `None` for a secret (and for
/// a name read from an env file).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct EnvRow {
    pub name: String,
    pub value: Option<String>,
    pub secret: bool,
    pub source: EnvSource,
    /// A secret whose value is not in the secret store (set it again).
    pub missing: bool,
}

/// Settings → Environment.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct AppEnv {
    pub vars: Vec<EnvRow>,
    /// What the store is called ("encrypted secret store").
    pub store: String,
    pub import_login_shell: bool,
    pub login_shell: crate::keys::LoginShellStatus,
}

/// One sandbox's environment: its own variables and what it inherits.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct SandboxEnv {
    pub sandbox: String,
    pub own: Vec<EnvRow>,
    /// App-wide variables, then the env file's names (provider keys are
    /// not listed: they depend on the agent).
    pub inherited: Vec<EnvRow>,
    pub env_file: Option<String>,
    /// Why the env file could not be read, when it could not.
    pub env_file_error: Option<String>,
    /// Changed since the sandbox was created: applies when it is recreated.
    pub pending: bool,
    /// Why Apply and recreate would be refused (no saved request, a
    /// project that isn't a git repository, …), or `None` when it can run.
    pub recreate_blocked: Option<String>,
}

/// A line of a `.env` file the import does not take, and why.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct EnvSkipped {
    pub line: u32,
    pub reason: String,
}

/// A variable an import would save.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct EnvImportRow {
    pub line: u32,
    pub name: String,
    /// `None` when the row is secret by default (its name looks like one):
    /// the value stays in Rust and is read again from the file on save.
    pub value: Option<String>,
    /// Suggested: the name looks like a secret.
    pub secret: bool,
    /// A variable of that name exists already (keep or replace).
    pub exists: bool,
}

/// What an import found in a file, before anything is saved.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct EnvImportPreview {
    pub path: String,
    pub rows: Vec<EnvImportRow>,
    pub skipped: Vec<EnvSkipped>,
}

/// A row the user chose to save (an existing name is replaced).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct EnvImportPick {
    pub name: String,
    pub secret: bool,
}

// ── .env parser ───────────────────────────────────────────────────────────

/// A parsed `.env` file: the variables (the last of a repeated name wins)
/// and the lines skipped.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct ParsedEnv {
    /// `(line, name, value)`, in file order.
    pub vars: Vec<(u32, String, String)>,
    pub skipped: Vec<EnvSkipped>,
    /// Lines of `skipped` that only set a name again (not errors).
    pub replaced: Vec<u32>,
}

impl std::fmt::Debug for ParsedEnv {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let names: Vec<&str> = self.vars.iter().map(|(_, n, _)| n.as_str()).collect();
        f.debug_struct("ParsedEnv")
            .field("names", &names)
            .field("skipped", &self.skipped)
            .finish()
    }
}

impl ParsedEnv {
    pub fn get(&self, name: &str) -> Option<&str> {
        self.vars
            .iter()
            .find(|(_, n, _)| n == name)
            .map(|(_, _, v)| v.as_str())
    }
}

/// What follows a closing quote must be blank or a `#` comment.
fn rest_ok(rest: &str) -> bool {
    let rest = rest.trim_start();
    rest.is_empty() || rest.starts_with('#')
}

/// One value: double quotes (with `\n`, `\r`, `\t`, `\"` and `\\` escapes),
/// single quotes (literal), or bare (an unquoted ` #` starts a comment).
/// No interpolation. `Err` is the reason the line is skipped.
fn parse_value(raw: &str) -> Result<String, String> {
    if let Some(body) = raw.strip_prefix('"') {
        let mut out = String::new();
        let mut chars = body.char_indices();
        while let Some((i, c)) = chars.next() {
            match c {
                '"' => {
                    return if rest_ok(&body[i + 1..]) {
                        Ok(out)
                    } else {
                        Err("text after the closing quote".into())
                    };
                }
                '\\' => match chars.next().map(|(_, c)| c) {
                    Some('n') => out.push('\n'),
                    Some('r') => out.push('\r'),
                    Some('t') => out.push('\t'),
                    Some('"') => out.push('"'),
                    Some('\\') => out.push('\\'),
                    Some(other) => {
                        out.push('\\');
                        out.push(other);
                    }
                    None => out.push('\\'),
                },
                c => out.push(c),
            }
        }
        return Err("the double quote is not closed on this line".into());
    }
    if let Some(body) = raw.strip_prefix('\'') {
        return match body.find('\'') {
            Some(end) if rest_ok(&body[end + 1..]) => Ok(body[..end].to_string()),
            Some(_) => Err("text after the closing quote".into()),
            None => Err("the single quote is not closed on this line".into()),
        };
    }
    let value = match raw.find(" #").or_else(|| raw.find("\t#")) {
        Some(at) => &raw[..at],
        None => raw,
    };
    Ok(value.trim_end().to_string())
}

/// Parse `.env` text: `KEY=VALUE`, `export KEY=VALUE`, `#` comments, blank
/// lines, single and double quotes (see [`parse_value`]). A line that is not
/// a valid assignment is reported in `skipped` with the reason; a name set
/// again replaces the earlier line (which is reported).
pub fn parse_dotenv(text: &str) -> ParsedEnv {
    let mut out = ParsedEnv::default();
    for (i, line) in text.split('\n').enumerate() {
        let n = u32::try_from(i + 1).unwrap_or(u32::MAX);
        let line = line.strip_suffix('\r').unwrap_or(line).trim_start();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let line = match line.strip_prefix("export") {
            Some(rest) if rest.starts_with([' ', '\t']) => rest.trim_start(),
            _ => line,
        };
        let mut skip = |reason: String| out.skipped.push(EnvSkipped { line: n, reason });
        let Some((name, raw)) = line.split_once('=') else {
            skip("no = sign".into());
            continue;
        };
        let name = name.trim_end();
        if let Err(why) = check_name(name) {
            skip(why);
            continue;
        }
        let value = match parse_value(raw.trim_start()) {
            Ok(v) => v,
            Err(why) => {
                skip(why);
                continue;
            }
        };
        if let Err(why) = check_value(name, &value) {
            skip(why);
            continue;
        }
        if let Some(at) = out.vars.iter().position(|(_, x, _)| x == name) {
            let (earlier, _, _) = out.vars.remove(at);
            out.replaced.push(earlier);
            out.skipped.push(EnvSkipped {
                line: earlier,
                reason: format!("{name} is set again on line {n}"),
            });
        }
        out.vars.push((n, name.to_string(), value));
    }
    out.skipped.sort_by_key(|s| s.line);
    out
}

/// The largest env file a sandbox reads at creation (bytes; the TUI's
/// `--env-file` limit).
pub const ENV_FILE_MAX: u64 = 1 << 20;

/// Read and parse a `.env` file for an import or its preview: a regular
/// UTF-8 file of at most [`IMPORT_MAX`] bytes (a symlink to one is
/// followed).
pub fn read_dotenv(path: &Path) -> Result<ParsedEnv, ApiError> {
    read_with(path, IMPORT_MAX, false)
}

/// Read and parse a sandbox's env file (at creation, when it is set, and
/// for the names its panel lists), with the TUI's `--env-file` guards: not
/// a symlink, a regular UTF-8 file of at most [`ENV_FILE_MAX`] bytes. Same
/// parser as [`read_dotenv`].
pub fn read_env_file(path: &Path) -> Result<ParsedEnv, ApiError> {
    read_with(path, ENV_FILE_MAX, true)
}

/// `parsed`'s lines that are not valid assignments, as one plain sentence
/// (line numbers and reasons, never values); `None` when every line reads.
/// A name set again is not an error (the later line wins).
pub fn unreadable_lines(path: &Path, parsed: &ParsedEnv) -> Option<String> {
    let bad: Vec<String> = parsed
        .skipped
        .iter()
        .filter(|s| !parsed.replaced.contains(&s.line))
        .map(|s| format!("line {} ({})", s.line, s.reason))
        .collect();
    (!bad.is_empty()).then(|| {
        format!(
            "The env file {} has lines that can't be read: {}. Fix them or choose another file",
            path.display(),
            bad.join("; ")
        )
    })
}

fn read_with(path: &Path, max: u64, refuse_symlink: bool) -> Result<ParsedEnv, ApiError> {
    let shown = path.display();
    let not_read = |e: std::io::Error| {
        let code = if e.kind() == std::io::ErrorKind::NotFound {
            ApiErrorCode::NotFound
        } else {
            ApiErrorCode::Conflict
        };
        ApiError::new(code, format!("could not read {shown}: {e}"))
    };
    if refuse_symlink
        && std::fs::symlink_metadata(path)
            .map_err(not_read)?
            .file_type()
            .is_symlink()
    {
        return Err(conflict(format!(
            "the env file {shown} is a symlink; choose the file it points to"
        )));
    }
    let meta = std::fs::metadata(path).map_err(not_read)?;
    if !meta.is_file() {
        return Err(conflict(format!("{shown} is not a regular file")));
    }
    let too_big = || {
        conflict(format!(
            "{shown} is larger than {} KiB; use a smaller env file",
            max / 1024
        ))
    };
    if meta.len() > max {
        return Err(too_big());
    }
    let bytes =
        std::fs::read(path).map_err(|e| conflict(format!("could not read {shown}: {e}")))?;
    if bytes.len() as u64 > max {
        return Err(too_big());
    }
    let text =
        String::from_utf8(bytes).map_err(|_| conflict(format!("{shown} is not UTF-8 text")))?;
    Ok(parse_dotenv(&text))
}

/// The import's preview of `parsed` (read from `path`); `existing` are the
/// names already set where it would save.
pub fn preview(path: &Path, parsed: &ParsedEnv, existing: &BTreeSet<String>) -> EnvImportPreview {
    EnvImportPreview {
        path: path.display().to_string(),
        rows: parsed
            .vars
            .iter()
            .map(|(line, name, value)| {
                let secret = looks_secret(name);
                EnvImportRow {
                    line: *line,
                    name: name.clone(),
                    value: (!secret).then(|| value.clone()),
                    secret,
                    exists: existing.contains(name),
                }
            })
            .collect(),
        skipped: parsed.skipped.clone(),
    }
}

/// `picks` as inputs with their values from `parsed` (a pick the file does
/// not have is an error).
fn picked_inputs(parsed: &ParsedEnv, picks: &[EnvImportPick]) -> Result<Vec<EnvInput>, ApiError> {
    picks
        .iter()
        .map(|p| {
            let value = parsed.get(&p.name).ok_or_else(|| {
                conflict(format!(
                    "{} is no longer in the file; preview it again",
                    p.name
                ))
            })?;
            Ok(EnvInput {
                name: p.name.clone(),
                value: Some(value.to_string()),
                secret: p.secret,
            })
        })
        .collect()
}

// ── Shared row logic ──────────────────────────────────────────────────────

/// Rows for `entries`; a secret is `missing` when `has_value` says the
/// secret store has none.
fn rows(entries: &[EnvEntry], source: EnvSource, has_value: &dyn Fn(&str) -> bool) -> Vec<EnvRow> {
    entries
        .iter()
        .map(|e| EnvRow {
            name: e.name.clone(),
            value: if e.secret { None } else { e.value.clone() },
            secret: e.secret,
            source,
            missing: e.secret && !has_value(&e.name),
        })
        .collect()
}

/// Whether the secret store holds `account` (a read error counts as no).
fn in_store(store: &dyn SecretStore, account: &str) -> bool {
    matches!(store.get(account), Ok(Some(_)))
}

/// Check `input` against the entry it replaces (if any) and return the
/// entry to store and the secret value to put in the secret store (if any).
fn plan_set(
    input: &EnvInput,
    current: Option<&EnvEntry>,
    current_secret: &dyn Fn() -> Result<Option<String>, ApiError>,
) -> Result<(EnvEntry, Option<String>), ApiError> {
    let name = input.name.trim();
    check_name(name).map_err(conflict)?;
    let value = match (&input.value, current) {
        (Some(v), _) => v.clone(),
        // An edit that keeps the value (e.g. only Secret changed).
        (None, Some(cur)) if cur.secret => current_secret()?.ok_or_else(|| {
            conflict(format!(
                "type a value for {name}: the secret store has none"
            ))
        })?,
        (None, Some(cur)) => cur.value.clone().unwrap_or_default(),
        (None, None) => return Err(conflict(format!("type a value for {name}"))),
    };
    check_value(name, &value).map_err(conflict)?;
    if input.secret && value.is_empty() {
        return Err(conflict(format!("type a value for {name}")));
    }
    let entry = EnvEntry {
        name: name.to_string(),
        value: (!input.secret).then(|| value.clone()),
        secret: input.secret,
        ..current.cloned().unwrap_or_default()
    };
    Ok((entry, input.secret.then_some(value)))
}

fn store_err(name: &str, e: String) -> ApiError {
    conflict(format!("could not save {name} in the secret store: {e}"))
}

// ── App-wide ──────────────────────────────────────────────────────────────

/// Settings → Environment's rows.
pub fn app_rows(settings: &SettingsStore, store: &dyn SecretStore) -> Vec<EnvRow> {
    rows(&settings.get().env.vars, EnvSource::App, &|n| {
        in_store(store, &app_account(n))
    })
}

/// The names of the app-wide variables a new sandbox gets (a secret only
/// when the secret store has its value): names only, never values. The New
/// sandbox sheet counts them as a credential source.
pub fn app_names(settings: &SettingsStore, store: &dyn SecretStore) -> BTreeSet<String> {
    app_rows(settings, store)
        .into_iter()
        .filter(|r| !r.missing)
        .map(|r| r.name)
        .collect()
}

/// Add or replace an app-wide variable. A secret's value goes into the
/// secret store first, then its row into `settings.json`; a variable that stops
/// being secret loses its secret-store entry after the row is saved.
pub fn app_set(
    settings: &SettingsStore,
    store: &dyn SecretStore,
    input: &EnvInput,
) -> Result<(), ApiError> {
    let name = input.name.trim().to_string();
    let current = settings.get().env.vars.into_iter().find(|v| v.name == name);
    let account = app_account(&name);
    let (entry, secret_value) = plan_set(input, current.as_ref(), &|| {
        store.get(&account).map_err(|e| store_err(&name, e))
    })?;
    if let Some(v) = &secret_value {
        store.set(&account, v).map_err(|e| store_err(&name, e))?;
    }
    let next = entry.clone();
    settings.update_with(|cur| {
        let mut vars = cur.env.vars.clone();
        match vars.iter_mut().find(|v| v.name == next.name) {
            Some(v) => *v = next.clone(),
            None => vars.push(next.clone()),
        }
        Ok(serde_json::json!({ "env": { "vars": vars } }))
    })?;
    if !entry.secret && current.is_some_and(|c| c.secret) {
        store.remove(&account).map_err(|e| {
            conflict(format!(
                "{name} is saved, but its old stored value was not removed: {e}"
            ))
        })?;
    }
    Ok(())
}

/// Delete an app-wide variable: its row first, then its stored value.
pub fn app_delete(
    settings: &SettingsStore,
    store: &dyn SecretStore,
    name: &str,
) -> Result<(), ApiError> {
    let Some(current) = settings.get().env.vars.into_iter().find(|v| v.name == name) else {
        return Err(ApiError::new(
            ApiErrorCode::NotFound,
            format!("{name} is not an app-wide variable"),
        ));
    };
    settings.update_with(|cur| {
        let vars: Vec<EnvEntry> = cur
            .env
            .vars
            .iter()
            .filter(|v| v.name != name)
            .cloned()
            .collect();
        Ok(serde_json::json!({ "env": { "vars": vars } }))
    })?;
    if current.secret {
        store.remove(&app_account(name)).map_err(|e| {
            conflict(format!(
                "{name} was deleted, but its stored value was not: {e}"
            ))
        })?;
    }
    Ok(())
}

/// Save `picks` from `parsed` as app-wide variables (one by one; the first
/// failure stops and is returned with how many were saved).
pub fn app_import(
    settings: &SettingsStore,
    store: &dyn SecretStore,
    parsed: &ParsedEnv,
    picks: &[EnvImportPick],
) -> Result<usize, ApiError> {
    let inputs = picked_inputs(parsed, picks)?;
    import_each(&inputs, |i| app_set(settings, store, i))
}

fn import_each(
    inputs: &[EnvInput],
    mut set: impl FnMut(&EnvInput) -> Result<(), ApiError>,
) -> Result<usize, ApiError> {
    for (n, input) in inputs.iter().enumerate() {
        if let Err(e) = set(input) {
            return Err(ApiError::new(
                e.code,
                format!("{} (saved {n} of {} before it)", e.message, inputs.len()),
            ));
        }
    }
    Ok(inputs.len())
}

/// The app-wide variables' values for a new sandbox. A secret whose value
/// is not in the secret store is an error naming it.
pub fn app_layer(
    settings: &SettingsStore,
    store: &dyn SecretStore,
) -> Result<Vec<(String, String)>, ApiError> {
    entries_layer(
        &settings.get().env.vars,
        |n| {
            store
                .get(&app_account(n))
                .map_err(|e| conflict(format!("could not read {n} from the secret store: {e}")))
        },
        "Settings → Environment",
    )
}

fn entries_layer(
    entries: &[EnvEntry],
    secret: impl Fn(&str) -> Result<Option<String>, ApiError>,
    where_: &str,
) -> Result<Vec<(String, String)>, ApiError> {
    entries
        .iter()
        .map(|e| {
            let value = if e.secret {
                secret(&e.name)?.ok_or_else(|| {
                    conflict(format!(
                        "{} has no value in the secret store; set it again in {where_}",
                        e.name
                    ))
                })?
            } else {
                e.value.clone().unwrap_or_default()
            };
            Ok((e.name.clone(), value))
        })
        .collect()
}

// ── Per sandbox ───────────────────────────────────────────────────────────

/// `$NANOSB_HOME/desktop/sandbox-env/<sandbox>.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct SandboxEnvFile {
    pub version: u32,
    /// The sandbox's own variables (a secret's value is in the secret store).
    pub vars: Vec<EnvEntry>,
    /// The sandbox's env file (read when it is created).
    pub env_file: Option<PathBuf>,
    /// Changed since the sandbox was created or recreated.
    pub pending: bool,
    /// When it was last changed in the panel (epoch ms; 0 = never): a
    /// change saved after a create or recreate started is kept pending.
    pub changed_ms: u64,
    /// What it was created from (no variables: they are `vars`), so
    /// recreating it keeps its agent, model, resources, project and branch.
    pub request: Option<NewAgentReq>,
}

impl Default for SandboxEnvFile {
    fn default() -> Self {
        Self {
            version: SANDBOX_ENV_VERSION,
            vars: Vec::new(),
            env_file: None,
            pending: false,
            changed_ms: 0,
            request: None,
        }
    }
}

fn epoch_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
        .unwrap_or(0)
}

/// Write `bytes` to `file` atomically (tmp file, fsync, rename), mode 0600.
fn write_atomic(file: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::os::unix::fs::OpenOptionsExt;
    let dir = file.parent().unwrap_or_else(|| Path::new("."));
    std::fs::create_dir_all(dir)?;
    let name = file
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let tmp = dir.join(format!(".{name}.{}.tmp", std::process::id()));
    let result = (|| {
        let mut f = std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(&tmp)?;
        f.write_all(bytes)?;
        f.sync_all()?;
        std::fs::rename(&tmp, file)?;
        std::fs::File::open(dir)?.sync_all()
    })();
    if result.is_err() {
        // Best effort: the original error is what matters.
        std::fs::remove_file(&tmp).ok();
    }
    result
}

/// The per-sandbox files (managed state). One lock serializes every
/// read-modify-write.
pub struct SandboxEnvStore {
    dir: PathBuf,
    lock: Mutex<()>,
}

impl SandboxEnvStore {
    /// The files under `dir` (`$NANOSB_HOME/desktop/sandbox-env`).
    pub fn new(dir: PathBuf) -> Self {
        Self {
            dir,
            lock: Mutex::new(()),
        }
    }

    /// The app's store under `home` (`$NANOSB_HOME`).
    pub fn for_home(home: &Path) -> Self {
        Self::new(crate::persist::desktop_dir(home).join(SANDBOX_ENV_DIR))
    }

    fn guard(&self) -> std::sync::MutexGuard<'_, ()> {
        self.lock.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// `<dir>/<sandbox>.json`; a name that is not a plain file name is refused.
    pub fn path(&self, sandbox: &str) -> Result<PathBuf, ApiError> {
        let plain = !sandbox.is_empty()
            && sandbox != "."
            && sandbox != ".."
            && !sandbox.contains(['/', '\\', '\0', ':']);
        if !plain {
            return Err(conflict(format!("'{sandbox}' is not a sandbox name")));
        }
        Ok(self.dir.join(format!("{sandbox}.json")))
    }

    /// The secret-store accounts of every sandbox's secrets
    /// (`sandbox:<sandbox>:<NAME>`), names only: what the one-time Keychain
    /// import looks for. An unreadable file is skipped.
    pub fn secret_accounts(&self) -> Vec<String> {
        let _g = self.guard();
        let Ok(entries) = std::fs::read_dir(&self.dir) else {
            return Vec::new();
        };
        let mut out = Vec::new();
        for entry in entries.flatten() {
            let path = entry.path();
            let Some(sandbox) = path
                .extension()
                .filter(|e| *e == "json")
                .and(path.file_stem())
                .and_then(|s| s.to_str())
            else {
                continue;
            };
            let Ok(file) = self.load(sandbox) else {
                continue;
            };
            out.extend(
                file.vars
                    .iter()
                    .filter(|v| v.secret)
                    .map(|v| sandbox_account(sandbox, &v.name)),
            );
        }
        out.sort();
        out
    }

    /// The sandbox's file (the defaults when it has none).
    pub fn load(&self, sandbox: &str) -> Result<SandboxEnvFile, ApiError> {
        let path = self.path(sandbox)?;
        let bytes = match std::fs::read(&path) {
            Ok(b) => b,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                return Ok(SandboxEnvFile::default())
            }
            Err(e) => {
                return Err(ApiError::internal(format!(
                    "could not read {}: {e}",
                    path.display()
                )))
            }
        };
        let file: SandboxEnvFile = serde_json::from_slice(&bytes)
            .map_err(|e| ApiError::internal(format!("{} is not valid: {e}", path.display())))?;
        if file.version > SANDBOX_ENV_VERSION {
            return Err(conflict(format!(
                "{} was saved by a newer Nanosandbox; this app can't change it",
                path.display()
            )));
        }
        Ok(file)
    }

    fn save(&self, sandbox: &str, file: &SandboxEnvFile) -> Result<(), ApiError> {
        let path = self.path(sandbox)?;
        let mut file = file.clone();
        file.version = SANDBOX_ENV_VERSION;
        if let Some(req) = file.request.as_mut() {
            // Its variables are `vars` (and secrets never go to a file).
            req.env.clear();
        }
        let json = serde_json::to_vec_pretty(&file)
            .map_err(|e| ApiError::internal(format!("serialize {}: {e}", path.display())))?;
        write_atomic(&path, &json)
            .map_err(|e| ApiError::internal(format!("could not save {}: {e}", path.display())))
    }

    /// Add or replace one of `sandbox`'s variables (marks it pending).
    pub fn set_var(
        &self,
        store: &dyn SecretStore,
        sandbox: &str,
        input: &EnvInput,
    ) -> Result<(), ApiError> {
        let _g = self.guard();
        let mut file = self.load(sandbox)?;
        let name = input.name.trim().to_string();
        let account = sandbox_account(sandbox, &name);
        let current = file.vars.iter().find(|v| v.name == name).cloned();
        let (entry, secret_value) = plan_set(input, current.as_ref(), &|| {
            store.get(&account).map_err(|e| store_err(&name, e))
        })?;
        if let Some(v) = &secret_value {
            store.set(&account, v).map_err(|e| store_err(&name, e))?;
        }
        match file.vars.iter_mut().find(|v| v.name == name) {
            Some(v) => *v = entry.clone(),
            None => file.vars.push(entry.clone()),
        }
        file.pending = true;
        file.changed_ms = epoch_ms();
        self.save(sandbox, &file)?;
        if !entry.secret && current.is_some_and(|c| c.secret) {
            store.remove(&account).map_err(|e| {
                conflict(format!(
                    "{name} is saved, but its old stored value was not removed: {e}"
                ))
            })?;
        }
        Ok(())
    }

    /// Delete one of `sandbox`'s variables (marks it pending).
    pub fn delete_var(
        &self,
        store: &dyn SecretStore,
        sandbox: &str,
        name: &str,
    ) -> Result<(), ApiError> {
        let _g = self.guard();
        let mut file = self.load(sandbox)?;
        let Some(at) = file.vars.iter().position(|v| v.name == name) else {
            return Err(ApiError::new(
                ApiErrorCode::NotFound,
                format!("{sandbox} has no variable {name}"),
            ));
        };
        let gone = file.vars.remove(at);
        file.pending = true;
        file.changed_ms = epoch_ms();
        self.save(sandbox, &file)?;
        if gone.secret {
            store.remove(&sandbox_account(sandbox, name)).map_err(|e| {
                conflict(format!(
                    "{name} was deleted, but its stored value was not: {e}"
                ))
            })?;
        }
        Ok(())
    }

    /// Set or clear `sandbox`'s env file (marks it pending). A file that
    /// cannot be read is refused.
    pub fn set_env_file(&self, sandbox: &str, path: Option<PathBuf>) -> Result<(), ApiError> {
        if let Some(p) = &path {
            let parsed = read_env_file(p)?;
            if let Some(msg) = unreadable_lines(p, &parsed) {
                return Err(conflict(msg));
            }
        }
        let _g = self.guard();
        let mut file = self.load(sandbox)?;
        file.env_file = path;
        file.pending = true;
        file.changed_ms = epoch_ms();
        self.save(sandbox, &file)
    }

    /// Save `picks` from `parsed` as `sandbox`'s own variables.
    pub fn import(
        &self,
        store: &dyn SecretStore,
        sandbox: &str,
        parsed: &ParsedEnv,
        picks: &[EnvImportPick],
    ) -> Result<usize, ApiError> {
        let inputs = picked_inputs(parsed, picks)?;
        import_each(&inputs, |i| self.set_var(store, sandbox, i))
    }

    /// A sandbox whose create started at `started_ms` (epoch ms) was
    /// created from `req`: its variables (secrets into the secret store), env
    /// file and request become its file, in one locked step. Changes saved
    /// in its panel after `started_ms` (while it was starting) are kept on
    /// top and stay pending: the sandbox did not get them. Anything else in
    /// the file was left by an earlier sandbox of the same name and is
    /// replaced (its secrets' secret-store entries removed).
    pub fn record_created(
        &self,
        store: &dyn SecretStore,
        sandbox: &str,
        req: &NewAgentReq,
        started_ms: u64,
    ) -> Result<(), ApiError> {
        let mut values = Vec::new();
        for input in &req.env {
            let value = input
                .value
                .clone()
                .ok_or_else(|| conflict(format!("type a value for {}", input.name)))?;
            values.push((input, value));
        }
        let _g = self.guard();
        let old = match self.load(sandbox) {
            Ok(f) => f,
            // An unreadable file is replaced; its secrets' names are unknown.
            Err(e) if e.code == ApiErrorCode::Internal => SandboxEnvFile::default(),
            Err(e) => return Err(e),
        };
        let keep = old.pending && old.changed_ms >= started_ms;
        let kept: Vec<EnvEntry> = if keep { old.vars.clone() } else { Vec::new() };
        let is_kept = |name: &str| kept.iter().any(|k| k.name == name);
        // A leftover secret's secret-store entry goes first (a new value under
        // the same name is set right after).
        let mut failed = Vec::new();
        for v in old.vars.iter().filter(|v| v.secret && !is_kept(&v.name)) {
            if store.remove(&sandbox_account(sandbox, &v.name)).is_err() {
                failed.push(v.name.clone());
            }
        }
        if !failed.is_empty() {
            return Err(conflict(format!(
                "could not remove {} from the secret store",
                failed.join(", ")
            )));
        }
        let mut vars = Vec::new();
        for (input, value) in values {
            if is_kept(&input.name) {
                continue;
            }
            if input.secret {
                store
                    .set(&sandbox_account(sandbox, &input.name), &value)
                    .map_err(|e| store_err(&input.name, e))?;
            }
            vars.push(EnvEntry {
                name: input.name.clone(),
                value: (!input.secret).then_some(value),
                secret: input.secret,
                ..EnvEntry::default()
            });
        }
        vars.extend(kept);
        let env_file = if keep {
            old.env_file.or_else(|| req.env_file.clone())
        } else {
            req.env_file.clone()
        };
        self.save(
            sandbox,
            &SandboxEnvFile {
                vars,
                env_file,
                pending: keep,
                changed_ms: if keep { old.changed_ms } else { 0 },
                request: Some(req.clone()),
                ..SandboxEnvFile::default()
            },
        )
    }

    /// The sandbox was recreated (the recreate started at `started_ms`)
    /// with its current variables; a change saved after that start stays
    /// pending.
    pub fn mark_applied(&self, sandbox: &str, started_ms: u64) -> Result<(), ApiError> {
        let _g = self.guard();
        let path = self.path(sandbox)?;
        if !path.exists() {
            return Ok(());
        }
        let mut file = self.load(sandbox)?;
        file.pending = file.pending && file.changed_ms >= started_ms;
        self.save(sandbox, &file)
    }

    /// Delete `sandbox`'s file and the secret-store entries of its secrets (the
    /// sandbox is gone). Nothing to delete is fine.
    pub fn forget(&self, store: &dyn SecretStore, sandbox: &str) -> Result<(), ApiError> {
        let _g = self.guard();
        let path = self.path(sandbox)?;
        let file = match self.load(sandbox) {
            Ok(f) => f,
            // An unreadable file still goes; its secrets' names are unknown.
            Err(e) if e.code == ApiErrorCode::Internal => SandboxEnvFile::default(),
            Err(e) => return Err(e),
        };
        let mut failed = Vec::new();
        for v in file.vars.iter().filter(|v| v.secret) {
            if store.remove(&sandbox_account(sandbox, &v.name)).is_err() {
                failed.push(v.name.clone());
            }
        }
        match std::fs::remove_file(&path) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => {
                return Err(ApiError::internal(format!(
                    "could not delete {}: {e}",
                    path.display()
                )))
            }
        }
        if !failed.is_empty() {
            return Err(conflict(format!(
                "could not remove {} from the secret store",
                failed.join(", ")
            )));
        }
        Ok(())
    }

    /// `sandbox`'s own variables' values (for recreating it).
    pub fn layer(
        &self,
        store: &dyn SecretStore,
        sandbox: &str,
    ) -> Result<Vec<(String, String)>, ApiError> {
        let file = self.load(sandbox)?;
        entries_layer(
            &file.vars,
            |n| {
                store
                    .get(&sandbox_account(sandbox, n))
                    .map_err(|e| conflict(format!("could not read {n} from the secret store: {e}")))
            },
            "the sandbox's environment",
        )
    }

    /// The panel's view of `sandbox`: its own variables, the app-wide ones
    /// and its env file's names.
    pub fn view(
        &self,
        settings: &SettingsStore,
        store: &dyn SecretStore,
        sandbox: &str,
    ) -> Result<SandboxEnv, ApiError> {
        let file = self.load(sandbox)?;
        let own = rows(&file.vars, EnvSource::Sandbox, &|n| {
            in_store(store, &sandbox_account(sandbox, n))
        });
        let mut inherited = app_rows(settings, store);
        let mut env_file_error = None;
        if let Some(path) = &file.env_file {
            match read_env_file(path) {
                Ok(parsed) => {
                    env_file_error = unreadable_lines(path, &parsed);
                    let names: BTreeMap<String, ()> =
                        parsed.vars.into_iter().map(|(_, k, _)| (k, ())).collect();
                    inherited.extend(names.into_keys().map(|name| EnvRow {
                        name,
                        value: None,
                        secret: false,
                        source: EnvSource::File,
                        missing: false,
                    }));
                }
                Err(e) => env_file_error = Some(e.message),
            }
        }
        Ok(SandboxEnv {
            sandbox: sandbox.to_string(),
            own,
            inherited,
            env_file: file.env_file.map(|p| p.display().to_string()),
            env_file_error,
            pending: file.pending,
            recreate_blocked: None,
        })
    }
}

#[cfg(test)]
#[path = "env_vars_tests.rs"]
mod tests;
