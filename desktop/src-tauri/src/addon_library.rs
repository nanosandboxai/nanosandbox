//! The library of an add-on's place ([`crate::addon_run`]): its skills, MCP servers, variables,
//! secrets, artifacts and registry logins beside those of this computer. The place asks the person itself before
//! anything is saved there, on a page of its own; only a deletion is asked here.
//!
//! An entry of this computer goes there only when the person copies it.

use std::path::Path;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use ts_rs::TS;

use crate::addon;
use crate::addon_run::{long, once, short, Fault, Runner, ANSWER};
use crate::commands::addon::told;
use crate::entry_store::StoreKind;
use crate::error::{ApiError, ApiErrorCode};
use crate::keys::SecretStore;
use crate::mcp_store::{McpAuth, McpItem, McpTransportSetting};
use crate::settings_store::SettingsStore;
use crate::{artifact_store, entry_store, mcp_store, registry_logins, skill_store};

const MAX_ENTRIES: usize = 1000;
/// How many changes one page asks for.
const MAX_CHANGES: usize = 20;
/// A file may be on its way.
const SAVE: Duration = Duration::from_secs(if cfg!(test) { 2 } else { 180 });

/// A kind of entry, in the order of the menu.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
#[serde(rename_all = "snake_case")]
pub enum PlaceKind {
    Skills,
    Mcp,
    Variables,
    Secrets,
    Artifacts,
    /// The logins for private image registries.
    Registries,
}

/// Whether the place is signed in to an MCP server for the person.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
#[serde(rename_all = "snake_case")]
pub enum PlaceSignIn {
    In,
    Out,
    /// The server ended it.
    Ended,
    /// The place does not know whether the server wants one.
    #[serde(other)]
    Unknown,
}

/// An entry as the list shows it. Never the value of a secret.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct PlaceEntry {
    pub id: String,
    /// Which state of it this is; it goes back with a change.
    pub revision: String,
    pub name: String,
    #[serde(default)]
    pub about: String,
    /// The variable it sets.
    pub variable: Option<String>,
    /// Every sandbox there gets it.
    #[serde(default)]
    pub all: bool,
    /// The ids of the projects there whose sandboxes get it.
    #[serde(default)]
    pub projects: Vec<String>,
    /// How many sandboxes there have it.
    #[serde(default)]
    pub sandboxes: u32,
    /// Of an MCP server. `None`: it can't have one.
    pub sign_in: Option<PlaceSignIn>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct PlaceValue {
    pub name: String,
    pub value: String,
}

/// What the form of an entry has; each kind uses its own fields.
#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
#[serde(default)]
pub struct PlaceEntryForm {
    pub name: Option<String>,
    pub description: Option<String>,
    /// Of a skill.
    pub instructions: Option<String>,
    /// A skill's whole `SKILL.md`, instead of the fields above.
    pub text: Option<String>,
    /// Of an MCP server: `stdio`, `http` or `sse`.
    pub transport: Option<String>,
    pub command: Option<String>,
    pub args: Option<Vec<String>>,
    pub env: Option<Vec<PlaceValue>>,
    pub url: Option<String>,
    pub headers: Option<Vec<PlaceValue>>,
    pub variable: Option<String>,
    /// The user name of a registry's login, whose `name` is the registry.
    pub username: Option<String>,
    /// Of a variable or a secret, or a registry's password. A place never says that of a secret
    /// or a registry.
    pub value: Option<String>,
    /// An artifact's file on this computer.
    pub file: Option<String>,
}

/// Its values stay out of every log.
impl std::fmt::Debug for PlaceEntryForm {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PlaceEntryForm")
            .field("name", &self.name)
            .finish_non_exhaustive()
    }
}

/// An entry as its form begins.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct PlaceEntrySheet {
    pub entry: PlaceEntryForm,
    pub revision: String,
}

/// A new or changed entry, as the page asks for it.
#[derive(Debug, Clone, Deserialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct PlaceChange {
    /// Its id there; the page chooses that of a new one.
    pub id: String,
    /// The state that is changed; `None`: it is new.
    pub revision: Option<String>,
    pub entry: PlaceEntryForm,
    /// The entry of this computer that is copied, instead of `entry`.
    pub from: Option<String>,
    /// The project there that gets a new one.
    pub project: Option<String>,
}

/// Changes that wait for the person on the place's page.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct PlaceAsked {
    pub id: String,
    /// What of the copied ones stays on this computer.
    pub notes: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
#[serde(rename_all = "snake_case")]
pub enum PlaceAskedState {
    Waiting,
    /// The person said yes, and it is being saved.
    Saving,
    Answered,
    Expired,
    /// The place can't say whether they were saved.
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
#[serde(rename_all = "snake_case")]
pub enum PlaceResultState {
    Done,
    /// The person said no to it.
    Refused,
    Failed,
}

/// What became of one change.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct PlaceResult {
    pub id: String,
    pub state: PlaceResultState,
    pub why: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct PlaceAnswer {
    pub state: PlaceAskedState,
    #[serde(default)]
    pub results: Vec<PlaceResult>,
}

/// The kind of a place that is meant.
#[derive(Debug, Clone, Deserialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct PlaceLibrary {
    pub place: String,
    pub kind: PlaceKind,
}

impl PlaceLibrary {
    fn ask(
        &self,
        runner: &Runner,
        what: &str,
        mut line: Value,
        opens: bool,
    ) -> Result<Value, Fault> {
        line["do"] = what.into();
        line["place"] = self.place.as_str().into();
        line["kind"] = json!(self.kind);
        let offered = |v: &crate::addon_run::AddOnView| v.has_library(&self.place, self.kind);
        match opens {
            true => runner.ask_page(offered, line, SAVE, &|_| {}),
            false => runner.ask(offered, line, ANSWER, &|_| {}),
        }
    }

    pub fn entries(&self, runner: &Runner) -> Result<Vec<PlaceEntry>, Fault> {
        let raw = self.ask(runner, "library", json!({}), false)?;
        let all = raw["entries"].as_array().ok_or(Fault::Silent)?;
        let read = |e: &Value| {
            let e = PlaceEntry::deserialize(e).ok()?;
            let known = addon::is_id(&e.id) && addon::is_id(&e.revision);
            known.then(|| PlaceEntry {
                name: short(&e.name),
                about: long(&e.about),
                variable: e.variable.as_deref().map(short),
                ..e
            })
        };
        let all = once(all.iter().filter_map(read), |e| &e.id);
        Ok(all.take(MAX_ENTRIES).collect())
    }

    /// An entry as it is, whole: what isn't changed goes back as it came.
    pub fn entry(&self, runner: &Runner, id: &str) -> Result<PlaceEntrySheet, Fault> {
        let raw = self.ask(runner, "library_entry", json!({ "entry": id }), false)?;
        let mut sheet: PlaceEntrySheet = serde_json::from_value(raw).map_err(|_| Fault::Silent)?;
        if matches!(self.kind, PlaceKind::Secrets | PlaceKind::Registries) {
            sheet.entry.value = None;
        }
        Ok(sheet)
    }

    /// Prepare changes; the add-on opens the page where the person says yes or no.
    pub fn save(
        &self,
        runner: &Runner,
        here: &Here,
        changes: Vec<PlaceChange>,
    ) -> Result<PlaceAsked, ApiError> {
        let refuse = |why: &str| ApiError::new(ApiErrorCode::InvalidInput, why);
        if changes.is_empty() || changes.len() > MAX_CHANGES {
            return Err(refuse("Choose 1 to 20 entries."));
        }
        let mut notes = Vec::new();
        let mut all = Vec::new();
        for change in changes {
            let mut entry = match &change.from {
                Some(id) => here.entry(self.kind, id, &mut notes)?,
                None => change.entry,
            };
            // (A file is read by its path: only one that this app takes itself.)
            match (self.kind, &entry.file) {
                (PlaceKind::Artifacts, Some(file)) => {
                    artifact_store::open(Path::new(file)).map(drop)?;
                }
                _ => entry.file = None,
            }
            let entry = serde_json::to_value(&entry)
                .map_err(|_| refuse("This entry can't be sent there."))?;
            all.push(json!({
                "kind": self.kind, "id": change.id, "revision": change.revision,
                "entry": entry, "project": change.project,
            }));
        }
        let asked = self
            .ask(runner, "library_save", json!({ "changes": all }), true)
            .map_err(told)?;
        let id = asked["asked"].as_str().filter(|id| addon::is_id(id));
        let id = id.ok_or_else(|| told(Fault::Silent))?.into();
        Ok(PlaceAsked { id, notes })
    }

    pub fn asked(&self, runner: &Runner, asked: &str) -> Result<PlaceAnswer, Fault> {
        let raw = self.ask(runner, "library_asked", json!({ "asked": asked }), false)?;
        let mut answer: PlaceAnswer = serde_json::from_value(raw).map_err(|_| Fault::Silent)?;
        for r in &mut answer.results {
            r.why = r.why.as_deref().map(long);
        }
        Ok(answer)
    }

    /// Open the page once more.
    pub fn again(&self, runner: &Runner, asked: &str) -> Result<(), Fault> {
        self.ask(runner, "library_again", json!({ "asked": asked }), true)
            .map(drop)
    }

    /// Take changes back that the person hasn't answered.
    pub fn cancel(&self, runner: &Runner, asked: &str) -> Result<(), Fault> {
        self.ask(runner, "library_cancel", json!({ "asked": asked }), false)
            .map(drop)
    }

    pub fn delete(&self, runner: &Runner, id: &str, revision: &str) -> Result<(), Fault> {
        let line = json!({ "entry": id, "revision": revision });
        self.ask(runner, "library_delete", line, false).map(drop)
    }

    /// Open the place's page where the person signs in to an MCP server.
    pub fn sign_in(&self, runner: &Runner, id: &str) -> Result<(), Fault> {
        self.ask(runner, "library_sign_in", json!({ "entry": id }), true)
            .map(drop)
    }

    pub fn sign_out(&self, runner: &Runner, id: &str) -> Result<(), Fault> {
        self.ask(runner, "library_sign_out", json!({ "entry": id }), false)
            .map(drop)
    }
}

/// The library of this computer.
pub struct Here<'a> {
    pub settings: &'a SettingsStore,
    pub secrets: &'a dyn SecretStore,
    pub home: &'a Path,
}

fn gone() -> ApiError {
    ApiError::new(ApiErrorCode::NotFound, "This entry isn't here any more.")
}

/// The variable that stands for a secret value of a server.
fn variable_of(key: &str) -> String {
    let name: String = key
        .chars()
        .map(|c| match c.is_ascii_alphanumeric() {
            true => c.to_ascii_uppercase(),
            false => '_',
        })
        .collect();
    match name.starts_with(|c: char| c.is_ascii_digit()) {
        true => format!("_{name}"),
        false => name,
    }
}

impl Here<'_> {
    /// Entry `id` for a place, and what of it stays here.
    fn entry(
        &self,
        kind: PlaceKind,
        id: &str,
        notes: &mut Vec<String>,
    ) -> Result<PlaceEntryForm, ApiError> {
        let none = PlaceEntryForm::default();
        let of = |kind| {
            let mut all = entry_store::list(self.settings, kind).into_iter();
            all.find(|e| e.id == id).ok_or_else(gone)
        };
        Ok(match kind {
            PlaceKind::Skills => {
                let mut all = skill_store::list(self.settings).into_iter();
                all.find(|e| e.id == id).ok_or_else(gone)?;
                let def = skill_store::content(self.home, id)?;
                PlaceEntryForm {
                    text: Some(skill_store::rendered_text(&def)?),
                    ..none
                }
            }
            PlaceKind::Mcp => {
                let mut all = mcp_store::list(self.settings).into_iter();
                let server = all.find(|e| e.id == id).ok_or_else(gone)?;
                if server.auth != McpAuth::default() {
                    notes.push(format!("{}: sign in to it again there.", server.name));
                }
                server_form(server, notes)
            }
            PlaceKind::Variables => {
                let e = of(StoreKind::Env)?;
                PlaceEntryForm {
                    name: Some(e.name),
                    variable: Some(e.variable),
                    value: e.value,
                    ..none
                }
            }
            PlaceKind::Secrets => {
                let e = of(StoreKind::Secret)?;
                let value = self.secrets.get(&entry_store::secret_account(id));
                let value = value.map_err(ApiError::internal)?;
                let Some(value) = value.filter(|v| !v.is_empty()) else {
                    let why = format!("The value of {} is missing on this computer.", e.name);
                    return Err(ApiError::new(ApiErrorCode::Conflict, why));
                };
                PlaceEntryForm {
                    name: Some(e.name),
                    variable: Some(e.variable),
                    value: Some(value),
                    ..none
                }
            }
            PlaceKind::Registries => {
                let all =
                    nanosb_registry_logins::load(self.home).map_err(registry_logins::failed)?;
                let (username, password) = all.get(id).ok_or_else(gone)?;
                PlaceEntryForm {
                    name: Some(id.into()),
                    username: Some(username.into()),
                    value: Some(password.into()),
                    ..none
                }
            }
            PlaceKind::Artifacts => {
                let e = artifact_store::get(self.settings, id)?;
                let file = artifact_store::content_file(self.home, &e.id);
                PlaceEntryForm {
                    name: Some(e.name),
                    file: Some(file.to_string_lossy().into_owned()),
                    ..none
                }
            }
        })
    }
}

/// A server without its secret values: whoever sees it there sees what stands in it.
fn server_form(server: mcp_store::McpEntry, notes: &mut Vec<String>) -> PlaceEntryForm {
    let mut wanted = Vec::new();
    let mut values = |items: Vec<McpItem>| -> Vec<PlaceValue> {
        let items = items.into_iter().map(|i| {
            let value = match i.secret() {
                true => {
                    let variable = variable_of(&i.key);
                    let value = format!("${{{variable}}}");
                    wanted.push(variable);
                    value
                }
                false => i.value.unwrap_or_default(),
            };
            let value = match &i.format {
                Some(format) => format.replace("{}", &value),
                None => value,
            };
            PlaceValue { name: i.key, value }
        });
        items.collect()
    };
    let none = PlaceEntryForm::default();
    let form = match server.transport {
        McpTransportSetting::Stdio { command, args, env } => PlaceEntryForm {
            transport: Some("stdio".into()),
            command: Some(command),
            args: Some(args),
            env: Some(values(env)),
            ..none
        },
        McpTransportSetting::Http { url, headers } => PlaceEntryForm {
            transport: Some("http".into()),
            url: Some(url),
            headers: Some(values(headers)),
            ..none
        },
        McpTransportSetting::Sse { url, headers } => PlaceEntryForm {
            transport: Some("sse".into()),
            url: Some(url),
            headers: Some(values(headers)),
            ..none
        },
    };
    if !wanted.is_empty() {
        let (name, wanted) = (&server.name, wanted.join(", "));
        notes.push(format!(
            "{name}: its keys stay here. Add them there as secrets that set {wanted}."
        ));
    }
    PlaceEntryForm {
        name: Some(server.name),
        description: Some(server.description),
        ..form
    }
}

#[cfg(test)]
#[path = "addon_library_tests.rs"]
mod tests;
