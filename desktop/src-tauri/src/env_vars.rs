//! Environment variables a sandbox starts with, besides its provider keys:
//! the store entries it uses ([`crate::entry_store`]: defaults it does not
//! exclude and entries it picks) and its env file.
//!
//! **Precedence** (later wins), as [`crate::new_agent::agent_env`] merges them:
//! default entries → provider keys (the key resolver's order) → the
//! sandbox's env file → the entries it picks → `--use-env` picks.
//!
//! **Storage.** Each sandbox's choices are
//! `$NANOSB_HOME/desktop/sandbox-env/<sandbox>.json` ([`SandboxEnvFile`]
//! version 2: its [`EntryPicks`], its env file path, the request it was
//! created from, whether it changed since and when it started), written
//! atomically, mode 0600. It holds entry ids only, never a value. Version 1
//! files held the sandbox's own variables (`vars`, a secret's value under
//! `sandbox:<sandbox>:<NAME>` in the secret store); they load with empty
//! picks and keep `vars` until the one-time migration
//! ([`crate::entry_migrate`]) converts them; until it has run, every write
//! to such a file (and a create or recreate under its name) is refused
//! ([`SandboxEnvStore::refuse_unmoved`]), so none drops them. The
//! app-wide variables of earlier versions (`settings.json` `env.vars`, a
//! secret's value under `env:<NAME>`) are still read for that migration. No
//! DTO carries a secret value, nothing logs one, and no plain file holds
//! one. A sandbox's file is deleted with the sandbox (`/kill`, `/destroy`,
//! Remove, prune, `/gc`).
//!
//! **Changes to a running sandbox** are saved and applied by recreating it
//! (`sandbox_recreate`): the runtime's `restart` re-boots the stored
//! config, which has no way to take a new environment.

use std::collections::BTreeSet;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::entry_store::{
    effective, secret_account, Entry, EntryInput, EntryPicks, StoreEntry, StoreKind, StoreList,
};
use crate::error::{ApiError, ApiErrorCode};
use crate::keys::{SecretStore, RESERVED_NAMES};
use crate::new_agent::NewAgentReq;
use crate::settings_store::SettingsStore;

/// The longest variable name.
pub const NAME_MAX: usize = 128;
/// The largest value (bytes).
pub const VALUE_MAX: usize = 32 * 1024;
/// The largest `.env` file the import reads (bytes).
pub const IMPORT_MAX: u64 = 256 * 1024;
/// The per-sandbox files' directory under `$NANOSB_HOME/desktop`.
pub const SANDBOX_ENV_DIR: &str = "sandbox-env";
/// The per-sandbox file's schema version.
pub const SANDBOX_ENV_VERSION: u32 = 2;
/// What the editor says after a per-sandbox change.
pub const APPLIES_ON_RECREATE: &str = "Saved. Applies when you recreate the sandbox.";

/// `/env KEY=VALUE` on a sandbox the app did not create (TUI, CLI,
/// `sandbox.yml`): the stores don't manage it.
pub const NOT_CREATED_IN_APP: &str =
    "This sandbox wasn't created in the app, so its variables can't be changed here.";

/// A change to a sandbox whose version 1 file still holds its own variables
/// (`vars`) while the one-time move ([`crate::entry_migrate`]) has not run:
/// writing the file would lose them.
pub const NOT_MOVED_YET: &str = "Your variables haven't been moved to the new Secrets and Environment pages yet. Restart the app to move them.";

/// What the panel, the drawer and `/env` say for a sandbox the app did not
/// create.
pub const NOT_CREATED_IN_APP_NOTE: &str =
    "This sandbox wasn't created in the app. Its variables come from where it was started.";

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

/// The secret store account of a variable that only `sandbox` has ([`OwnVar`]), and of a
/// version 1 file's secret variable.
pub fn sandbox_account(sandbox: &str, name: &str) -> String {
    format!("sandbox:{sandbox}:{name}")
}

/// A variable that the launch form gives to one sandbox only. Its value is kept in the
/// secret store until the sandbox is deleted; files have its name alone
/// ([`NewAgentReq::own_env`]).
#[derive(Clone, PartialEq, Eq, Deserialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct OwnVar {
    pub name: String,
    pub value: String,
}

impl std::fmt::Debug for OwnVar {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "OwnVar({})", self.name)
    }
}

/// Refuse a name or value a sandbox can't have, and a name that is there twice.
pub fn check_own(vars: &[OwnVar]) -> Result<(), ApiError> {
    let mut seen = BTreeSet::new();
    for v in vars {
        check_name(&v.name).map_err(conflict)?;
        check_value(&v.name, &v.value).map_err(conflict)?;
        if v.value.is_empty() {
            return Err(conflict(format!("{} has no value", v.name)));
        }
        if !seen.insert(&v.name) {
            return Err(conflict(format!("{} is there twice", v.name)));
        }
    }
    Ok(())
}

/// The variables `names` that only `sandbox` has, with their values.
pub fn own_vars(
    store: &dyn SecretStore,
    sandbox: &str,
    names: &[String],
) -> Result<Vec<OwnVar>, ApiError> {
    names
        .iter()
        .map(|name| match store.get(&sandbox_account(sandbox, name)) {
            Ok(Some(value)) if !value.is_empty() => Ok(OwnVar {
                name: name.clone(),
                value,
            }),
            Ok(_) => Err(conflict(format!(
                "{name} of {sandbox} has no value in the secret store any more"
            ))),
            Err(e) => Err(conflict(format!(
                "could not read {name} of {sandbox} from the secret store: {e}"
            ))),
        })
        .collect()
}

// ── DTOs (names and plain values only) ─────────────────────────────────────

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
    /// `None` when the row goes to Secrets by default (its name looks like
    /// a secret): the value stays in Rust and is read again from the file on
    /// save.
    pub value: Option<String>,
    /// The store it is offered for: Secrets when the name looks like a
    /// secret ([`looks_secret`]), else Environment. The user may switch it.
    pub kind: StoreKind,
    /// The stores that already have an entry of this name: importing the
    /// row into one of them replaces that entry's value (*Replace*); leaving
    /// it out keeps the entry (*Keep*).
    pub exists: Vec<StoreKind>,
}

/// What an import found in a file, before anything is saved.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct EnvImportPreview {
    pub path: String,
    pub rows: Vec<EnvImportRow>,
    pub skipped: Vec<EnvSkipped>,
}

/// A row the user chose to import, and into which store (an entry of that
/// name in that store has its value replaced).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct EnvImportPick {
    pub name: String,
    pub kind: StoreKind,
}

/// Both stores after an import.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct EnvImportResult {
    pub env: StoreList,
    pub secrets: StoreList,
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

/// Each variable of a `.env` file with its value, once every line of it reads.
pub fn file_vars(path: &Path) -> Result<Vec<(String, String)>, ApiError> {
    let parsed = read_dotenv(path)?;
    match unreadable_lines(path, &parsed) {
        Some(why) => Err(ApiError::new(ApiErrorCode::Conflict, why)),
        None => Ok(parsed.vars.into_iter().map(|(_, n, v)| (n, v)).collect()),
    }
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

/// The import's preview of `parsed` (read from `path`), compared with the
/// entries of the Environment (`env`) and Secrets (`secrets`) stores by
/// name.
pub fn preview(
    path: &Path,
    parsed: &ParsedEnv,
    env: &[Entry],
    secrets: &[Entry],
) -> EnvImportPreview {
    EnvImportPreview {
        path: path.display().to_string(),
        rows: parsed
            .vars
            .iter()
            .map(|(line, name, value)| {
                let kind = if looks_secret(name) {
                    StoreKind::Secret
                } else {
                    StoreKind::Env
                };
                let exists = [(StoreKind::Env, env), (StoreKind::Secret, secrets)]
                    .into_iter()
                    .filter(|(_, list)| list.iter().any(|e| &e.name == name))
                    .map(|(k, _)| k)
                    .collect();
                EnvImportRow {
                    line: *line,
                    name: name.clone(),
                    value: (kind == StoreKind::Env).then(|| value.clone()),
                    kind,
                    exists,
                }
            })
            .collect(),
        skipped: parsed.skipped.clone(),
    }
}

/// The variables of the default entries every sandbox gets unless it
/// excludes them (a Secret entry only when the secret store has its value):
/// names only, never values. The New sandbox sheet counts them as a
/// credential source.
pub fn app_names(settings: &SettingsStore, store: &dyn SecretStore) -> BTreeSet<String> {
    let s = settings.get();
    let accounts: Vec<String> = s
        .secrets
        .entries
        .iter()
        .filter(|e| e.default)
        .map(|e| secret_account(&e.id))
        .collect();
    let present = store.present(&accounts).unwrap_or_else(|e| {
        eprintln!("nanosb-desktop: could not read from the secret store: {e}");
        Default::default()
    });
    s.env
        .entries
        .iter()
        .filter(|e| e.default)
        .map(|e| e.variable.clone())
        .chain(
            s.secrets
                .entries
                .iter()
                .filter(|e| e.default && present.contains(&secret_account(&e.id)))
                .map(|e| e.variable.clone()),
        )
        .collect()
}

// ── Per sandbox ───────────────────────────────────────────────────────────

/// `$NANOSB_HOME/desktop/sandbox-env/<sandbox>.json`.
///
/// Version 1 files also held the sandbox's own variables (`vars`); this
/// struct does not read them, so a version 1 file loads with empty `picks`.
/// Loading never rewrites a file, and the writes that only mark a sandbox
/// (env file, pending) keep a version 1 file's other fields: its `vars`
/// stay for the one-time migration.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct SandboxEnvFile {
    pub version: u32,
    /// The store entries it picks and the defaults it excludes.
    pub picks: EntryPicks,
    /// The sandbox's env file (read when it is created).
    pub env_file: Option<PathBuf>,
    /// Changed since the sandbox was created or recreated.
    pub pending: bool,
    /// When it was last changed in the panel (epoch ms; 0 = never): a
    /// change saved after a create or recreate started is kept pending.
    pub changed_ms: u64,
    /// When `picks` were last saved in the panel (epoch ms; 0 = never):
    /// picks saved after a create started are kept over the request's.
    pub picks_changed_ms: u64,
    /// When the create or recreate the sandbox runs from started (epoch ms;
    /// 0 = unknown): a store entry it uses that changed later is "changed
    /// since start".
    pub applied_ms: u64,
    /// What it was created from (no picks: they are `picks`), so
    /// recreating it keeps its agent, model, resources, project and branch.
    pub request: Option<NewAgentReq>,
}

impl Default for SandboxEnvFile {
    fn default() -> Self {
        Self {
            version: SANDBOX_ENV_VERSION,
            picks: EntryPicks::default(),
            env_file: None,
            pending: false,
            changed_ms: 0,
            picks_changed_ms: 0,
            applied_ms: 0,
            request: None,
        }
    }
}

/// One store entry in a sandbox's picker: whether the sandbox uses it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct PickRow {
    pub id: String,
    pub kind: StoreKind,
    pub name: String,
    pub variable: String,
    /// An Environment entry's value; always `None` for a Secret entry.
    pub value: Option<String>,
    /// A default for all sandboxes.
    pub default: bool,
    /// The projects whose new sandboxes get it ([`crate::project_gets`]).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    #[ts(as = "Option<Vec<String>>", optional)]
    pub projects: Vec<String>,
    /// The sandbox uses it ([`crate::entry_store::effective`]).
    pub ticked: bool,
    /// A Secret entry whose value the secret store does not have.
    pub missing: bool,
}

/// One sandbox's environment: every store entry (Secrets, then
/// Environment) and whether it uses it, its env file and its state.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct SandboxEnv {
    pub sandbox: String,
    /// The app created it (it has a sandbox-env file, or its create is
    /// running in the app): the stores manage its variables. `false` for a
    /// TUI, CLI or `sandbox.yml` sandbox, which then has no `entries`.
    pub managed: bool,
    pub entries: Vec<PickRow>,
    /// Its saved picks (ids only): what the panel applies a tick to
    /// ([`crate::entry_store::tick`]). Rebuilding them from `entries` would
    /// lose a pick of an entry that became a default later.
    pub picks: EntryPicks,
    /// The names of the variables that only it has ([`OwnVar`]).
    pub own: Vec<String>,
    pub env_file: Option<String>,
    /// Why the env file could not be read, when it could not.
    pub env_file_error: Option<String>,
    /// Its picks or env file changed since it was created: applies when it
    /// is recreated.
    pub pending: bool,
    /// An entry it uses changed after its create or recreate started.
    pub changed_since_start: bool,
    /// Why Apply and recreate would be refused (no saved request, a
    /// project that isn't a git repository, …), or `None` when it can run.
    pub recreate_blocked: Option<String>,
    /// What a recreate keeps, for its confirm (`None` when it is blocked).
    pub recreate_keeps: Option<RecreateKeeps>,
}

/// What a recreate of a sandbox keeps of it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct RecreateKeeps {
    pub work: RecreateWork,
    pub disk: RecreateDisk,
    /// It runs its saved prompt again.
    pub headless: bool,
    /// It works on its own disk (Windows, made by 0.4.0-rc1 to rc5): what was
    /// saved of that and what the new sandbox won't have. The confirm offers
    /// Recreate anyway, which gives that up.
    pub loses: Option<String>,
}

/// Where the sandbox works.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub enum RecreateWork {
    /// A clone of its repository, made anew from its branch.
    Clone,
    /// Clones of a folder's repositories.
    Clones,
    /// The project folder itself.
    Folder,
    /// No project.
    None,
}

/// What becomes of the sandbox's own writable disk.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub enum RecreateDisk {
    Kept,
    /// It has none: it starts from its image again.
    New,
    /// Damaged, so replaced (`supervisor::disk_swap`).
    Replaced,
    /// It does not start with this one, so it gets a new one; this one has the user's files
    /// and is kept in its folder.
    SetAside,
}

/// What the runtime makes of the writable disk of the sandbox in `dir` at its
/// next create. `dir_root`: `NANOSB_OCI_ROOTFS=dir`, it boots without one.
pub fn recreate_disk(dir: &Path, dir_root: bool) -> RecreateDisk {
    match nanosb_host::supervisor::disk_swap::is_replaced(dir) {
        Some(true) => return RecreateDisk::SetAside,
        Some(false) => return RecreateDisk::Replaced,
        None => {}
    }
    // (Whatever its `disk` limit is now.)
    if dir.join("rw.ext4").exists() && !dir_root {
        RecreateDisk::Kept
    } else {
        RecreateDisk::New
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
    crate::persist::refuse_linked_desktop(file)?;
    let dir = file.parent().unwrap_or_else(|| Path::new("."));
    std::fs::create_dir_all(dir)?;
    let name = file
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let tmp = dir.join(format!(".{name}.{}.tmp", std::process::id()));
    let result = (|| {
        let mut f = crate::fsio::create_private(&tmp)?;
        f.write_all(bytes)?;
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

/// The names of a version 1 file's secret variables (`vars` with
/// `secret: true`; their values are under [`sandbox_account`]). Empty for a
/// missing, unreadable or version 2 file.
fn v1_secret_names(path: &Path) -> Vec<String> {
    let Ok(bytes) = std::fs::read(path) else {
        return Vec::new();
    };
    let Ok(raw) = serde_json::from_slice::<serde_json::Value>(&bytes) else {
        return Vec::new();
    };
    raw.get("vars")
        .and_then(|v| v.as_array())
        .into_iter()
        .flatten()
        .filter(|v| v.get("secret").and_then(|s| s.as_bool()) == Some(true))
        .filter_map(|v| v.get("name").and_then(|n| n.as_str()).map(str::to_string))
        .collect()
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

    /// `sandbox` has a file: the app created it (or a change was saved for
    /// it while the app was creating it), so the stores manage its
    /// variables. A TUI, CLI or `sandbox.yml` sandbox has none.
    pub fn has_file(&self, sandbox: &str) -> bool {
        self.path(sandbox).is_ok_and(|p| p.exists())
    }

    /// The sandboxes that have a file, by name.
    fn names(&self) -> Vec<String> {
        let Ok(entries) = std::fs::read_dir(&self.dir) else {
            return Vec::new();
        };
        let mut out: Vec<String> = entries
            .flatten()
            .filter_map(|entry| {
                let path = entry.path();
                path.extension()
                    .filter(|e| *e == "json")
                    .and(path.file_stem())
                    .and_then(|s| s.to_str())
                    .filter(|s| !s.starts_with('.'))
                    .map(str::to_string)
            })
            .collect();
        out.sort();
        out
    }

    /// Every sandbox's file that can be read, by name.
    fn files(&self) -> Vec<(String, SandboxEnvFile)> {
        self.names()
            .into_iter()
            .filter_map(|n| self.load(&n).ok().map(|f| (n, f)))
            .collect()
    }

    /// Refuse ([`NOT_MOVED_YET`]) a change to `sandbox` while its file is
    /// version 1 with its own variables (`vars`) and the one-time move has
    /// not run (`$NANOSB_HOME/desktop/store.migrated` is absent): every
    /// write, and a create or recreate under its name, would drop them. A
    /// missing or unreadable file, or one without `vars`, is not refused here.
    pub fn refuse_unmoved(&self, sandbox: &str) -> Result<(), ApiError> {
        let path = self.path(sandbox)?;
        let moved = self
            .dir
            .parent()
            .is_some_and(|d| d.join(crate::entry_migrate::MARKER_FILE).exists());
        if moved {
            return Ok(());
        }
        let Ok(bytes) = std::fs::read(&path) else {
            return Ok(());
        };
        let Ok(raw) = serde_json::from_slice::<serde_json::Value>(&bytes) else {
            return Ok(());
        };
        let v1 = raw
            .get("version")
            .and_then(serde_json::Value::as_u64)
            .unwrap_or(1)
            < 2;
        let has_vars = raw
            .get("vars")
            .and_then(serde_json::Value::as_array)
            .is_some_and(|v| !v.is_empty());
        if v1 && has_vars {
            return Err(conflict(NOT_MOVED_YET));
        }
        Ok(())
    }

    /// The sandbox's file (the defaults when it has none). Never rewrites it.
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

    /// Write `file` as a version 2 file.
    fn save(&self, sandbox: &str, file: &SandboxEnvFile) -> Result<(), ApiError> {
        let path = self.path(sandbox)?;
        let mut file = file.clone();
        file.version = SANDBOX_ENV_VERSION;
        if let Some(req) = file.request.as_mut() {
            // Its picks are `picks`.
            req.picks = EntryPicks::default();
        }
        let json = serde_json::to_vec_pretty(&file)
            .map_err(|e| ApiError::internal(format!("serialize {}: {e}", path.display())))?;
        write_atomic(&path, &json)
            .map_err(|e| ApiError::internal(format!("could not save {}: {e}", path.display())))
    }

    /// Set `fields` in `sandbox`'s file and keep everything else as it is
    /// (a version 1 file stays version 1 with its `vars`). Call with the lock
    /// held.
    fn patch(&self, sandbox: &str, fields: serde_json::Value) -> Result<(), ApiError> {
        // Refuses a newer or damaged file the way a load does.
        let current = self.load(sandbox)?;
        let path = self.path(sandbox)?;
        let mut raw: serde_json::Value = match std::fs::read(&path) {
            Ok(bytes) => serde_json::from_slice(&bytes)
                .map_err(|e| ApiError::internal(format!("{} is not valid: {e}", path.display())))?,
            Err(_) => serde_json::to_value(&current)
                .map_err(|e| ApiError::internal(format!("serialize {}: {e}", path.display())))?,
        };
        let (Some(obj), serde_json::Value::Object(fields)) = (raw.as_object_mut(), fields) else {
            return Err(ApiError::internal(format!(
                "{} is not a JSON object",
                path.display()
            )));
        };
        obj.extend(fields);
        let json = serde_json::to_vec_pretty(&raw)
            .map_err(|e| ApiError::internal(format!("serialize {}: {e}", path.display())))?;
        write_atomic(&path, &json)
            .map_err(|e| ApiError::internal(format!("could not save {}: {e}", path.display())))
    }

    /// The sandboxes that have a file, by name (the one-time migration,
    /// [`crate::entry_migrate`]).
    pub(crate) fn sandbox_names(&self) -> Vec<String> {
        self.names()
    }

    /// Write `file` as `sandbox`'s version 2 file ([`crate::entry_migrate`]).
    pub(crate) fn write_v2(&self, sandbox: &str, file: &SandboxEnvFile) -> Result<(), ApiError> {
        let _g = self.guard();
        self.save(sandbox, file)
    }

    /// Put `bytes` back as `sandbox`'s file, as they were read (a failed
    /// migration's undo, [`crate::entry_migrate`]).
    pub(crate) fn write_raw(&self, sandbox: &str, bytes: &[u8]) -> Result<(), ApiError> {
        let _g = self.guard();
        let path = self.path(sandbox)?;
        write_atomic(&path, bytes)
            .map_err(|e| ApiError::internal(format!("could not save {}: {e}", path.display())))
    }

    /// Set `sandbox`'s picks (marks it pending).
    pub fn set_picks(&self, sandbox: &str, picks: EntryPicks) -> Result<(), ApiError> {
        let _g = self.guard();
        self.refuse_unmoved(sandbox)?;
        let mut file = self.load(sandbox)?;
        file.picks = picks;
        file.pending = true;
        file.changed_ms = epoch_ms();
        file.picks_changed_ms = file.changed_ms;
        self.save(sandbox, &file)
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
        self.refuse_unmoved(sandbox)?;
        self.patch(
            sandbox,
            serde_json::json!({
                "env_file": path,
                "pending": true,
                "changed_ms": epoch_ms(),
            }),
        )
    }

    /// The sandboxes whose `picks.picked` holds entry `id` (not those that
    /// get it as a default): [`crate::entry_store::save`]'s `pickers`.
    pub fn pickers_of(&self, id: &str) -> Vec<String> {
        self.files()
            .into_iter()
            .filter(|(_, f)| f.picks.picked.iter().any(|p| p == id))
            .map(|(n, _)| n)
            .collect()
    }

    /// The sandboxes (with a file) whose effective set holds entry `id`:
    /// "Used by", the delete confirm.
    pub fn users_of(&self, settings: &SettingsStore, id: &str) -> Vec<String> {
        let s = settings.get();
        self.files()
            .into_iter()
            .filter(|(_, f)| {
                let eff = effective(&s.env.entries, &s.secrets.entries, &f.picks);
                eff.defaults.iter().chain(&eff.picked).any(|e| e.id == id)
            })
            .map(|(n, _)| n)
            .collect()
    }

    /// Mark `sandboxes` pending: what they get changes at their next
    /// recreate.
    fn mark_pending(&self, sandboxes: &BTreeSet<String>) -> Result<(), ApiError> {
        let _g = self.guard();
        for sandbox in sandboxes {
            self.refuse_unmoved(sandbox)?;
        }
        let now = epoch_ms();
        for sandbox in sandboxes {
            self.patch(
                sandbox,
                serde_json::json!({ "pending": true, "changed_ms": now }),
            )?;
        }
        Ok(())
    }

    /// Mark every sandbox that uses one of the entries `ids` pending (the
    /// entries are about to be deleted: they lose them at their next
    /// recreate).
    pub fn mark_users_pending(
        &self,
        settings: &SettingsStore,
        ids: &[String],
    ) -> Result<(), ApiError> {
        let mut users: BTreeSet<String> = BTreeSet::new();
        for id in ids {
            users.extend(self.users_of(settings, id));
        }
        self.mark_pending(&users)
    }

    /// Add or edit a store entry ([`crate::entry_store::save`]), refusing a
    /// Variable change that would make a sandbox pick two entries for one
    /// variable ([`Self::pickers_of`]).
    ///
    /// When its value, Variable or Default changed, a sandbox that starts or
    /// stops using it (a default switched on or off, a Variable another of
    /// its entries now sets) is marked pending; one that uses it before and
    /// after shows it as "changed since start" ([`Self::view`]).
    pub fn save_entry(
        &self,
        settings: &SettingsStore,
        store: &dyn SecretStore,
        kind: StoreKind,
        input: EntryInput,
    ) -> Result<Entry, ApiError> {
        let before = input.id.as_ref().and_then(|id| {
            crate::entry_store::list(settings, kind)
                .into_iter()
                .find(|e| &e.id == id)
                .map(|e| {
                    let users: BTreeSet<String> = self.users_of(settings, id).into_iter().collect();
                    (e.changed_ms, users)
                })
        });
        let saved =
            crate::entry_store::save(settings, store, kind, input, &|id| self.pickers_of(id))?;
        let (changed, before) = match before {
            Some((changed_ms, users)) => (changed_ms != saved.changed_ms, users),
            None => (true, BTreeSet::new()),
        };
        if changed {
            let after: BTreeSet<String> = self.users_of(settings, &saved.id).into_iter().collect();
            let moved: BTreeSet<String> = before.symmetric_difference(&after).cloned().collect();
            self.mark_pending(&moved).map_err(|e| {
                ApiError::new(
                    e.code,
                    format!(
                        "{} is saved, but {} could not be marked as changed: {}",
                        saved.name,
                        moved.into_iter().collect::<Vec<_>>().join(", "),
                        e.message
                    ),
                )
            })?;
        }
        Ok(saved)
    }

    /// Delete store entries ([`crate::entry_store::delete`]); the sandboxes
    /// using them are marked pending first.
    pub fn delete_entries(
        &self,
        settings: &SettingsStore,
        store: &dyn SecretStore,
        kind: StoreKind,
        ids: &[String],
    ) -> Result<(), ApiError> {
        self.mark_users_pending(settings, ids)?;
        crate::entry_store::delete(settings, store, kind, ids)
    }

    /// `kind`'s store page: its entries with the sandboxes using each, and
    /// `label`, the secret store's name.
    pub fn store_list(
        &self,
        settings: &SettingsStore,
        store: &dyn SecretStore,
        kind: StoreKind,
        label: &str,
    ) -> StoreList {
        let entries: Vec<StoreEntry> =
            crate::entry_store::rows(settings, store, kind, &|id| self.users_of(settings, id));
        StoreList {
            entries,
            store: label.to_string(),
        }
    }

    /// Import `picks` from `parsed` (a `.env` file read again on apply, so
    /// no value crosses IPC): each into the store it names. An entry of that
    /// name in that store has its value replaced (its Variable and Default
    /// stay); otherwise a new entry, not a default, sets the variable of
    /// that name. Every pick must still be in the file (checked before
    /// anything is saved); the first failure stops and says how many were
    /// saved before it.
    pub fn import_entries(
        &self,
        settings: &SettingsStore,
        store: &dyn SecretStore,
        parsed: &ParsedEnv,
        picks: &[EnvImportPick],
    ) -> Result<usize, ApiError> {
        let values: Vec<&str> = picks
            .iter()
            .map(|p| {
                parsed.get(&p.name).ok_or_else(|| {
                    conflict(format!(
                        "{} is no longer in the file; preview it again",
                        p.name
                    ))
                })
            })
            .collect::<Result<_, _>>()?;
        for (n, (pick, value)) in picks.iter().zip(values).enumerate() {
            let existing = crate::entry_store::list(settings, pick.kind)
                .into_iter()
                .find(|e| e.name == pick.name);
            let input = match existing {
                Some(e) => EntryInput {
                    id: Some(e.id),
                    name: e.name,
                    variable: e.variable,
                    value: Some(value.to_string()),
                    default: e.default,
                },
                None => EntryInput {
                    id: None,
                    name: pick.name.clone(),
                    variable: pick.name.clone(),
                    value: Some(value.to_string()),
                    default: false,
                },
            };
            if let Err(e) = self.save_entry(settings, store, pick.kind, input) {
                return Err(ApiError::new(
                    e.code,
                    format!("{} (saved {n} of {} before it)", e.message, picks.len()),
                ));
            }
        }
        Ok(picks.len())
    }

    /// `/env KEY=VALUE` in `sandbox`'s pane. A shared entry is never
    /// edited: when the sandbox picks a Secret entry for `key` that only it
    /// uses, is not a default and is named `KEY`, `KEY (<sandbox>)` or
    /// `KEY (<sandbox>, N)`, its value is replaced. Otherwise a new Secret
    /// entry (not a default) is added, named `KEY`, else `KEY (<sandbox>)`,
    /// else `KEY (<sandbox>, 2)`, `… 3`, … (the first name the Secrets store
    /// does not have), and picked for the sandbox, which unticks any other
    /// entry for `key` there ([`crate::entry_store::tick`]). Applies at the
    /// next recreate.
    pub fn set_own_secret(
        &self,
        settings: &SettingsStore,
        store: &dyn SecretStore,
        sandbox: &str,
        key: &str,
        value: &str,
    ) -> Result<Entry, ApiError> {
        check_name(key).map_err(conflict)?;
        if value.is_empty() {
            return Err(conflict(format!("type a value for {key}")));
        }
        self.refuse_unmoved(sandbox)?;
        let picks = self.load(sandbox)?.picks;
        let suffixed = format!("{key} ({sandbox})");
        let numbered = format!("{key} ({sandbox}, ");
        let own_name = |name: &str| {
            name == key
                || name == suffixed
                || name
                    .strip_prefix(&numbered)
                    .and_then(|rest| rest.strip_suffix(')'))
                    .is_some_and(|n| n.parse::<u32>().is_ok())
        };
        let secrets = crate::entry_store::list(settings, StoreKind::Secret);
        let own = secrets.iter().find(|e| {
            picks.picked.contains(&e.id)
                && e.variable == key
                && !e.default
                && own_name(&e.name)
                && self.users_of(settings, &e.id) == [sandbox]
        });
        let saved = match own {
            Some(e) => self.save_entry(
                settings,
                store,
                StoreKind::Secret,
                EntryInput {
                    id: Some(e.id.clone()),
                    name: e.name.clone(),
                    variable: key.to_string(),
                    value: Some(value.to_string()),
                    default: false,
                },
            )?,
            None => {
                let taken = |name: &str| secrets.iter().any(|e| e.name == name);
                let name = [key.to_string(), suffixed.clone()]
                    .into_iter()
                    .chain((2u32..).map(|n| format!("{key} ({sandbox}, {n})")))
                    .find(|n| !taken(n))
                    .ok_or_else(|| ApiError::internal("no free entry name"))?;
                self.save_entry(
                    settings,
                    store,
                    StoreKind::Secret,
                    EntryInput {
                        id: None,
                        name,
                        variable: key.to_string(),
                        value: Some(value.to_string()),
                        default: false,
                    },
                )?
            }
        };
        self.tick_on(settings, sandbox, &saved.id)?;
        Ok(saved)
    }

    /// Tick entry `id` for `sandbox` ([`crate::entry_store::tick`]) in one
    /// locked step; marks it pending when its picks change.
    fn tick_on(&self, settings: &SettingsStore, sandbox: &str, id: &str) -> Result<(), ApiError> {
        let _g = self.guard();
        self.refuse_unmoved(sandbox)?;
        let mut file = self.load(sandbox)?;
        let s = settings.get();
        let before = file.picks.clone();
        crate::entry_store::tick(
            &s.env.entries,
            &s.secrets.entries,
            &mut file.picks,
            id,
            true,
        );
        if file.picks == before {
            return Ok(());
        }
        file.pending = true;
        file.changed_ms = epoch_ms();
        file.picks_changed_ms = file.changed_ms;
        self.save(sandbox, &file)
    }

    /// A sandbox whose create started at `started_ms` (epoch ms) was
    /// created from `req`: its picks, env file and request become its file,
    /// in one locked step. Changes saved in its panel after `started_ms`
    /// (while it was starting) are kept and stay pending: the sandbox did
    /// not get them. Anything else in the file was left by an earlier
    /// sandbox of the same name and is replaced (a version 1 file's
    /// secret-store values removed). The values of the variables that only it has
    /// (`own`, by name in `req`) go to the secret store.
    pub fn record_created(
        &self,
        store: &dyn SecretStore,
        sandbox: &str,
        req: &NewAgentReq,
        own: &[OwnVar],
        started_ms: u64,
    ) -> Result<(), ApiError> {
        let _g = self.guard();
        self.refuse_unmoved(sandbox)?;
        let path = self.path(sandbox)?;
        let old = match self.load(sandbox) {
            Ok(f) => f,
            // An unreadable file is replaced.
            Err(e) if e.code == ApiErrorCode::Internal => SandboxEnvFile::default(),
            Err(e) => return Err(e),
        };
        let failed: Vec<String> = v1_secret_names(&path)
            .into_iter()
            .chain(old.request.iter().flat_map(|r| r.own_env.clone()))
            .filter(|n| store.remove(&sandbox_account(sandbox, n)).is_err())
            .collect();
        if !failed.is_empty() {
            return Err(conflict(format!(
                "could not remove {} from the secret store",
                failed.join(", ")
            )));
        }
        for v in own {
            store
                .set(&sandbox_account(sandbox, &v.name), &v.value)
                .map_err(|e| conflict(format!("could not keep {}: {e}", v.name)))?;
        }
        let keep = old.pending && old.changed_ms >= started_ms;
        // Only picks saved after the start replace the request's (a later
        // env file alone keeps the picks the sandbox started with).
        let keep_picks = keep && old.picks_changed_ms >= started_ms;
        let env_file = if keep {
            old.env_file.or_else(|| req.env_file.clone())
        } else {
            req.env_file.clone()
        };
        let (picks, picks_changed_ms) = if keep_picks {
            (old.picks, old.picks_changed_ms)
        } else {
            (req.picks.clone(), 0)
        };
        self.save(
            sandbox,
            &SandboxEnvFile {
                picks,
                env_file,
                pending: keep,
                changed_ms: if keep { old.changed_ms } else { 0 },
                picks_changed_ms,
                applied_ms: started_ms,
                request: Some(req.clone()),
                ..SandboxEnvFile::default()
            },
        )
    }

    /// The sandbox was recreated (the recreate started at `started_ms`)
    /// with its current picks; a change saved after that start stays
    /// pending.
    pub fn mark_applied(&self, sandbox: &str, started_ms: u64) -> Result<(), ApiError> {
        let _g = self.guard();
        let path = self.path(sandbox)?;
        if !path.exists() {
            return Ok(());
        }
        self.refuse_unmoved(sandbox)?;
        let mut file = self.load(sandbox)?;
        file.pending = file.pending && file.changed_ms >= started_ms;
        file.applied_ms = started_ms;
        self.save(sandbox, &file)
    }

    /// Delete `sandbox`'s file (the sandbox is gone), and what the secret store has
    /// for it alone. Nothing to delete is fine.
    pub fn forget(&self, store: &dyn SecretStore, sandbox: &str) -> Result<(), ApiError> {
        let _g = self.guard();
        let path = self.path(sandbox)?;
        let own = self.load(sandbox).ok().and_then(|f| f.request);
        let failed: Vec<String> = v1_secret_names(&path)
            .into_iter()
            .chain(own.into_iter().flat_map(|r| r.own_env))
            .filter(|n| store.remove(&sandbox_account(sandbox, n)).is_err())
            .collect();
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

    /// [`Self::view`] for a sandbox the stores manage: one with a file, or
    /// whose create is running in the app (`creating`). Any other sandbox
    /// (TUI, CLI, `sandbox.yml`) gets no entries and `managed: false`: it
    /// doesn't get the store's defaults, so none are listed.
    pub fn view_managed(
        &self,
        settings: &SettingsStore,
        store: &dyn SecretStore,
        sandbox: &str,
        creating: bool,
    ) -> Result<SandboxEnv, ApiError> {
        if creating || self.has_file(sandbox) {
            return self.view(settings, store, sandbox);
        }
        self.path(sandbox)?;
        Ok(SandboxEnv {
            sandbox: sandbox.to_string(),
            managed: false,
            entries: Vec::new(),
            picks: EntryPicks::default(),
            own: Vec::new(),
            env_file: None,
            env_file_error: None,
            pending: false,
            changed_since_start: false,
            recreate_blocked: None,
            recreate_keeps: None,
        })
    }

    /// The panel's view of `sandbox`: every store entry and whether it uses
    /// it, its env file, and whether it changed since it started.
    pub fn view(
        &self,
        settings: &SettingsStore,
        store: &dyn SecretStore,
        sandbox: &str,
    ) -> Result<SandboxEnv, ApiError> {
        let file = self.load(sandbox)?;
        let s = settings.get();
        let eff = effective(&s.env.entries, &s.secrets.entries, &file.picks);
        let used: Vec<&Entry> = eff.defaults.iter().chain(&eff.picked).copied().collect();
        let accounts: Vec<String> = s
            .secrets
            .entries
            .iter()
            .map(|e| secret_account(&e.id))
            .collect();
        // A store that can't be read says nothing about what is missing.
        let present = match store.present(&accounts) {
            Ok(p) => Some(p),
            Err(e) => {
                eprintln!("nanosb-desktop: could not read from the secret store: {e}");
                None
            }
        };
        let row = |kind: StoreKind, e: &Entry| PickRow {
            id: e.id.clone(),
            kind,
            name: e.name.clone(),
            variable: e.variable.clone(),
            value: match kind {
                StoreKind::Env => e.value.clone(),
                StoreKind::Secret => None,
            },
            default: e.default,
            projects: e.projects.clone(),
            ticked: used.iter().any(|u| u.id == e.id),
            missing: kind == StoreKind::Secret
                && present
                    .as_ref()
                    .is_some_and(|p| !p.contains(&secret_account(&e.id))),
        };
        let entries = s
            .secrets
            .entries
            .iter()
            .map(|e| row(StoreKind::Secret, e))
            .chain(s.env.entries.iter().map(|e| row(StoreKind::Env, e)))
            .collect();
        let changed_since_start =
            file.applied_ms > 0 && used.iter().any(|e| e.changed_ms > file.applied_ms);
        let env_file_error = file
            .env_file
            .as_ref()
            .and_then(|path| match read_env_file(path) {
                Ok(parsed) => unreadable_lines(path, &parsed),
                Err(e) => Some(e.message),
            });
        Ok(SandboxEnv {
            sandbox: sandbox.to_string(),
            managed: true,
            entries,
            picks: file.picks,
            own: file.request.map(|r| r.own_env).unwrap_or_default(),
            env_file: file.env_file.map(|p| p.display().to_string()),
            env_file_error,
            pending: file.pending,
            changed_since_start,
            recreate_blocked: None,
            recreate_keeps: None,
        })
    }
}

#[cfg(test)]
#[path = "env_vars_tests.rs"]
mod tests;
