//! What the person looks at in a sandbox of one of the add-on's places: its
//! logs, files and changes, and what the panel says is in it
//! ([`crate::addon_run`]). Only read, never written.

use serde::{Deserialize, Serialize};
use serde_json::json;
use ts_rs::TS;

use crate::addon_pr::{self, AddOnPrOpen, AddOnPullRequest};
use crate::addon_run::{long, short, AddOnAct, Fault, Runner, ANSWER};
use crate::sessions::AgentSession;

/// Of a folder's entries, and of the files of all repositories together.
const MAX_ROWS: usize = 5000;
const MAX_REPOSITORIES: usize = 50;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
#[serde(tag = "do", rename_all = "snake_case")]
pub enum AddOnLook {
    Logs,
    Folder {
        path: String,
    },
    File {
        path: String,
    },
    Changes,
    Diff {
        repository: String,
        file: String,
    },
    Sessions,
    Outputs,
    Artifacts,
    Gets,
    Usage,
    /// What a pull request for this repository would hold.
    PullRequest {
        repository: String,
    },
}

/// The answer to an [`AddOnLook`] of the same name.
#[derive(Debug, Clone, PartialEq, Serialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
#[serde(tag = "is", rename_all = "snake_case")]
pub enum AddOnSeen {
    Logs(AddOnLogs),
    Folder(AddOnFolder),
    File(AddOnFile),
    Changes(AddOnChanges),
    Diff(AddOnDiff),
    Sessions(AddOnSessions),
    Outputs(AddOnGivenFiles),
    Artifacts(AddOnGivenFiles),
    Gets(AddOnHas),
    Usage(AddOnUsage),
    PullRequest(Box<AddOnPullRequest>),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct AddOnLogs {
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct AddOnFolder {
    pub entries: Vec<AddOnEntry>,
    /// There are more than these.
    #[serde(default)]
    pub more: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct AddOnEntry {
    pub name: String,
    pub kind: AddOnEntryKind,
    #[serde(default)]
    pub size: Option<f64>,
    #[serde(default)]
    pub link: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
#[serde(rename_all = "snake_case")]
pub enum AddOnEntryKind {
    Folder,
    File,
    #[serde(other)]
    Other,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct AddOnFile {
    #[serde(default)]
    pub size: Option<f64>,
    /// `None` when it is no text, or too long.
    pub text: Option<String>,
    #[serde(default)]
    pub too_long: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct AddOnChanges {
    pub repositories: Vec<AddOnRepository>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct AddOnRepository {
    pub path: String,
    #[serde(default)]
    pub branch: Option<String>,
    pub files: Vec<AddOnChangedFile>,
    #[serde(default)]
    pub more: bool,
    /// The pull request that was made of it.
    #[serde(default)]
    pub pull_request: Option<AddOnPrOpen>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct AddOnChangedFile {
    pub path: String,
    #[serde(default)]
    pub added: Option<f64>,
    #[serde(default)]
    pub removed: Option<f64>,
    pub status: AddOnFileStatus,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
#[serde(rename_all = "snake_case")]
pub enum AddOnFileStatus {
    Added,
    Deleted,
    #[serde(other)]
    Changed,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct AddOnDiff {
    /// As git writes it.
    pub text: String,
    #[serde(default)]
    pub binary: bool,
    /// It was cut.
    #[serde(default)]
    pub more: bool,
}

/// The saved conversations of its agent, the newest first.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct AddOnSessions {
    /// Its agent can go on with a saved one.
    pub supported: bool,
    #[serde(default)]
    pub can_delete: bool,
    pub sessions: Vec<AgentSession>,
}

/// Its outputs, or the files that it was given.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct AddOnGivenFiles {
    pub files: Vec<AddOnGivenFile>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct AddOnGivenFile {
    /// In its home, as a [`AddOnLook::File`] takes it.
    pub path: String,
    #[serde(default)]
    pub size: Option<f64>,
    #[serde(default)]
    pub updated_ms: Option<f64>,
}

/// The skills, servers and variables that it has. Never a value.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct AddOnHas {
    pub entries: Vec<AddOnHasEntry>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct AddOnHasEntry {
    pub id: String,
    pub kind: AddOnHasKind,
    pub name: String,
    #[serde(default)]
    pub about: Option<String>,
    /// What is the matter with it: that a restart brings it, or why it was left out.
    #[serde(default)]
    pub state: Option<String>,
    #[serde(default)]
    pub secret: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
#[serde(rename_all = "snake_case")]
pub enum AddOnHasKind {
    Skill,
    Mcp,
    Variable,
    #[serde(other)]
    Other,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct AddOnUsage {
    /// How many of its processors are busy, such as 0.4, and how many it has.
    pub cpus: f64,
    #[serde(default)]
    pub of_cpus: Option<f64>,
    /// In bytes.
    pub memory: f64,
    #[serde(default)]
    pub of_memory: Option<f64>,
}

impl AddOnLook {
    /// What a sandbox `can` for it.
    fn act(&self) -> AddOnAct {
        match self {
            Self::Logs => AddOnAct::Logs,
            Self::Folder { .. } | Self::File { .. } => AddOnAct::Files,
            Self::Changes | Self::Diff { .. } => AddOnAct::Changes,
            Self::Sessions => AddOnAct::Sessions,
            Self::Outputs => AddOnAct::Outputs,
            Self::Artifacts => AddOnAct::Artifacts,
            Self::Gets => AddOnAct::Gets,
            Self::Usage => AddOnAct::Usage,
            Self::PullRequest { .. } => AddOnAct::PullRequest,
        }
    }

    /// Ask the add-on for it, if the sandbox can now.
    pub fn ask(&self, runner: &Runner, place: &str, sandbox: &str) -> Result<AddOnSeen, Fault> {
        let line = json!({ "do": "look", "place": place, "sandbox": sandbox, "look": self });
        let got = runner.ask(
            |view| view.allows(place, sandbox, self.act()),
            line,
            ANSWER,
            &|_| {},
        )?;
        let seen = match self {
            Self::Logs => serde_json::from_value(got).map(AddOnSeen::Logs),
            Self::Folder { .. } => serde_json::from_value(got).map(|mut f: AddOnFolder| {
                f.more |= f.entries.len() > MAX_ROWS;
                f.entries.truncate(MAX_ROWS);
                AddOnSeen::Folder(f)
            }),
            Self::File { .. } => serde_json::from_value(got).map(AddOnSeen::File),
            Self::Changes => serde_json::from_value(got).map(|mut c: AddOnChanges| {
                c.repositories.truncate(MAX_REPOSITORIES);
                let mut room = MAX_ROWS;
                for r in &mut c.repositories {
                    r.more |= r.files.len() > room;
                    r.files.truncate(room);
                    room -= r.files.len();
                    let opens = |p: &AddOnPrOpen| addon_pr::page(&p.url).is_some();
                    r.pull_request = r.pull_request.take().filter(opens);
                }
                AddOnSeen::Changes(c)
            }),
            Self::Diff { .. } => serde_json::from_value(got).map(AddOnSeen::Diff),
            Self::Sessions => serde_json::from_value(got).map(|mut s: AddOnSessions| {
                s.sessions.truncate(MAX_ROWS);
                for one in &mut s.sessions {
                    one.title = long(&one.title);
                }
                AddOnSeen::Sessions(s)
            }),
            Self::Outputs => given(got).map(AddOnSeen::Outputs),
            Self::Artifacts => given(got).map(AddOnSeen::Artifacts),
            Self::Gets => serde_json::from_value(got).map(|mut h: AddOnHas| {
                h.entries.truncate(MAX_ROWS);
                for one in &mut h.entries {
                    one.name = short(&one.name);
                    one.about = one.about.as_deref().map(long);
                    one.state = one.state.as_deref().map(long);
                }
                AddOnSeen::Gets(h)
            }),
            Self::Usage => serde_json::from_value(got).map(AddOnSeen::Usage),
            Self::PullRequest { .. } => addon_pr::seen(got).map(|p| {
                runner.link(p.give.iter().map(|g| g.item.clone()));
                AddOnSeen::PullRequest(Box::new(p))
            }),
        };
        seen.map_err(|_| Fault::Refused("The add-on's answer can't be read.".into()))
    }
}

fn given(got: serde_json::Value) -> serde_json::Result<AddOnGivenFiles> {
    let mut all: AddOnGivenFiles = serde_json::from_value(got)?;
    all.files.truncate(MAX_ROWS);
    Ok(all)
}
