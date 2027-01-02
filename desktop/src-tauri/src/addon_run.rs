//! A running add-on (`docs/desktop-addons.md`): its program is started when
//! [`crate::addon`] takes it, and the two talk in JSON lines. It sends what to
//! show, as data; the app draws it and sends back what the person chose.

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdout, Stdio};
use std::sync::mpsc::{channel, sync_channel, Receiver, Sender, SyncSender};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::addon::{self, AddOn, Trust, FORMAT};
use crate::addon_library::PlaceKind;
use crate::startup::StartupStep;

pub const VIEW_EVENT: &str = "app://addon";
pub const NOTICE_EVENT: &str = "app://addon-notice";

const MAX_LINE: u64 = 1024 * 1024;
const LINES_A_SECOND: u32 = 50;
/// At most one notification in this time; more are dropped.
const NOTICES: Duration = Duration::from_secs(2);
/// How long it may take to say that it is ready. (Tests too: macOS checks each new script when
/// it first runs, which takes seconds when many start at once.)
const READY: Duration = Duration::from_secs(10);
/// How long after something the person chose a page may open.
const OPENS: Duration = Duration::from_secs(60);
/// An add-on that ends is started again after these, then left alone.
const AGAIN: [Duration; 3] = [
    Duration::from_secs(1),
    Duration::from_secs(5),
    Duration::from_secs(30),
];
/// One that ran this long starts with a clean slate.
const STEADY: Duration = Duration::from_secs(10 * 60);

const MAX_MENU: usize = 8;
const MAX_BUTTONS: usize = 4;
const MAX_PLACES: usize = 4;
const MAX_SANDBOXES: usize = 500;
const MAX_PROJECTS: usize = 500;
const MAX_REPOSITORIES: usize = 50;
const MAX_STEPS: usize = 20;
const MAX_FACTS: usize = 12;
/// Links of answers that are kept: each repository of a form can have one.
const MAX_LINKS: usize = 200;
/// How long the add-on has for an answer.
pub const ANSWER: Duration = Duration::from_secs(if cfg!(test) { 2 } else { 30 });

/// What the program gets of the app's environment.
const KEPT: &[&str] = if cfg!(windows) {
    &[
        "SYSTEMROOT",
        "USERPROFILE",
        "LOCALAPPDATA",
        "APPDATA",
        "TEMP",
        "TMP",
        "ALL_PROXY",
        "HTTPS_PROXY",
        "HTTP_PROXY",
        "NO_PROXY",
    ]
} else {
    &[
        "HOME",
        "LANG",
        "TMPDIR",
        "DBUS_SESSION_BUS_ADDRESS",
        "XDG_RUNTIME_DIR",
        "ALL_PROXY",
        "HTTPS_PROXY",
        "HTTP_PROXY",
        "NO_PROXY",
        "all_proxy",
        "https_proxy",
        "http_proxy",
        "no_proxy",
    ]
};

/// The system's own programs, not what the person's shell finds.
fn system_path() -> std::ffi::OsString {
    if cfg!(windows) {
        let root = std::env::var_os("SYSTEMROOT").unwrap_or_else(|| "C:\\Windows".into());
        return Path::new(&root).join("System32").into_os_string();
    }
    "/usr/bin:/bin:/usr/sbin:/sbin".into()
}

/// How a text of an add-on stands out.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
#[serde(rename_all = "snake_case")]
pub enum AddOnTone {
    #[default]
    Info,
    Success,
    Warning,
    Error,
}

/// Everything the app shows of its add-on.
#[derive(Debug, Clone, PartialEq, Serialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct AddOnView {
    /// The add-on's own name, on its dialogs and notifications.
    pub name: String,
    pub account: Option<AddOnAccount>,
    pub menu: Vec<AddOnMenuLine>,
    pub foot: Option<AddOnBox>,
    pub dialog: Option<AddOnDialog>,
    pub places: Vec<AddOnPlace>,
}

/// Where sandboxes run besides this computer.
#[derive(Debug, Clone, PartialEq, Serialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct AddOnPlace {
    pub id: String,
    pub name: String,
    pub icon: Option<String>,
    /// Why it can't be used now.
    pub off: Option<String>,
    pub sandboxes: Vec<AddOnSandbox>,
    /// Its projects. `None`: it has none, or they aren't known yet.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub projects: Option<Vec<AddOnProject>>,
    /// Why its projects may be out of date. None can be used meanwhile.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub projects_old: Option<String>,
    /// The kinds of its library that can be managed here.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    #[ts(as = "Option<Vec<PlaceKind>>", optional)]
    pub library: Vec<PlaceKind>,
    /// Its identities can be seen here.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    #[ts(as = "Option<bool>", optional)]
    pub identities: bool,
    /// It says whether it can use an image, and takes one for a project.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    #[ts(as = "Option<bool>", optional)]
    pub images: bool,
}

/// A project of a place: its sandboxes run there.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct AddOnProject {
    pub id: String,
    pub name: String,
    /// Which state of it this is; it goes back with a change. `None`: it can't be changed here.
    #[serde(default)]
    pub revision: Option<String>,
    /// The agent that was chosen for it.
    pub agent: Option<String>,
    #[serde(default)]
    pub repositories: Vec<AddOnProjectRepository>,
    pub last_used_ms: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct AddOnProjectRepository {
    pub address: String,
    /// The branch that work is based on.
    pub branch: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct AddOnSandbox {
    pub id: String,
    pub name: String,
    pub agent: Option<String>,
    pub state: AddOnSandboxState,
    pub project: Option<String>,
    /// The id of that project, one of the place's.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub project_id: Option<String>,
    pub branch: Option<String>,
    pub started_ms: Option<f64>,
    /// When it ends by itself.
    pub ends_ms: Option<f64>,
    pub note: Option<String>,
    /// It is running, and stands still until it is resumed.
    #[serde(default)]
    pub paused: bool,
    /// Those of its start, in order. They stay when one of them failed.
    #[serde(default)]
    pub steps: Vec<StartupStep>,
    /// Why it is not working.
    pub problem: Option<String>,
    /// What the panel says of it under Details, besides the fields above.
    #[serde(default)]
    pub facts: Vec<AddOnFact>,
    /// What the person can do with it now.
    #[serde(default)]
    pub can: Vec<AddOnAct>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct AddOnFact {
    pub label: String,
    pub value: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
#[serde(rename_all = "snake_case")]
pub enum AddOnSandboxState {
    Starting,
    Running,
    Stopping,
    Stopped,
    Error,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
#[serde(rename_all = "snake_case")]
pub enum AddOnAct {
    Start,
    Stop,
    Remove,
    Pause,
    Resume,
    /// Stop it and start it again.
    Restart,
    /// Do the failed step of its start again.
    Retry,
    /// It ends an hour later.
    Extend,
    Terminal,
    /// A shell beside its agent.
    Shell,
    Logs,
    Files,
    Changes,
    /// The saved conversations of its agent.
    Sessions,
    Outputs,
    /// The files that it was given.
    Artifacts,
    /// The skills, servers and variables that it has.
    Gets,
    /// What it uses of its processors and memory.
    Usage,
    /// Its new commits go to the repository, with a pull request.
    PullRequest,
    /// The place asks the person on a page of its own whether this computer may use it.
    Allow,
    /// Its page in the person's browser.
    Page,
}

impl AddOnAct {
    /// Whether it is asked for and done. The others are opened, or looked at
    /// ([`crate::addon_look`]).
    fn is_done(self) -> bool {
        match self {
            Self::Start | Self::Stop | Self::Remove => true,
            Self::Pause | Self::Resume | Self::Restart | Self::Retry => true,
            Self::Extend | Self::Allow | Self::Page => true,
            Self::Terminal | Self::Shell | Self::Logs | Self::Files | Self::Changes => false,
            Self::Sessions | Self::Outputs | Self::Artifacts | Self::Gets | Self::Usage => false,
            Self::PullRequest => false,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct AddOnAccount {
    pub name: String,
    pub detail: Option<String>,
}

/// A line of the account menu; without `item` it is a heading.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct AddOnMenuLine {
    pub item: Option<String>,
    pub label: String,
    pub icon: Option<String>,
    /// Why it can't be chosen now.
    pub off: Option<String>,
}

/// The box at the left panel's foot.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct AddOnBox {
    pub label: String,
    pub value: Option<String>,
    /// The value in the slim panel.
    pub short: Option<String>,
    #[serde(default)]
    pub tone: AddOnTone,
    pub note: Option<String>,
    pub item: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct AddOnDialog {
    pub title: String,
    pub text: String,
    #[serde(default)]
    pub buttons: Vec<AddOnButton>,
    /// The item chosen when the person closes the dialog.
    pub close: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct AddOnButton {
    pub item: String,
    pub label: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct AddOnNotice {
    /// The add-on's own name.
    pub name: String,
    pub tone: AddOnTone,
    pub title: String,
    pub detail: Option<String>,
}

/// One line of an add-on, as it came.
#[derive(Deserialize)]
#[serde(tag = "is", rename_all = "snake_case")]
enum Line {
    Ready {
        format: u64,
    },
    View(Box<RawView>),
    Notice {
        #[serde(default)]
        tone: AddOnTone,
        title: String,
        detail: Option<String>,
    },
    Open {
        page: String,
    },
    Sandboxes {
        place: String,
        list: Vec<serde_json::Value>,
    },
    Projects {
        place: String,
        list: Vec<serde_json::Value>,
        old: Option<String>,
    },
    Answer {
        id: u64,
        #[serde(default)]
        ok: serde_json::Value,
        error: Option<String>,
        #[serde(default)]
        unsure: bool,
        #[serde(default)]
        over: bool,
        #[serde(default)]
        changed: bool,
    },
    Progress {
        id: u64,
        text: String,
    },
    #[serde(other)]
    Other,
}

#[derive(Deserialize)]
struct RawView {
    account: Option<AddOnAccount>,
    menu: Option<Vec<RawMenuLine>>,
    r#box: Option<AddOnBox>,
    dialog: Option<AddOnDialog>,
    places: Option<Vec<RawPlace>>,
}

#[derive(Deserialize)]
struct RawPlace {
    id: String,
    name: String,
    icon: Option<String>,
    off: Option<String>,
    library: Option<Vec<serde_json::Value>>,
    identities: Option<bool>,
    images: Option<bool>,
}

#[derive(Deserialize)]
struct RawMenuLine {
    item: Option<String>,
    label: Option<String>,
    heading: Option<String>,
    icon: Option<String>,
    off: Option<String>,
}

/// A text as the app shows it: one line, nothing that turns its direction or
/// hides in it, at most `max` characters.
fn clean(text: &str, max: usize) -> String {
    let shown = |c: &char| {
        !c.is_control()
            && !matches!(c, '\u{61c}' | '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2060}'..='\u{2069}' | '\u{feff}' | '\u{ad}' | '\u{180e}' | '\u{fff9}'..='\u{fffb}' | '\u{e0000}'..='\u{e007f}')
    };
    let text: String = text.chars().filter(shown).take(max + 1).collect();
    if text.chars().count() <= max {
        return text;
    }
    text.chars().take(max - 1).chain(['…']).collect()
}

pub fn short(text: &str) -> String {
    clean(text, 80)
}

pub fn long(text: &str) -> String {
    clean(text, 400)
}

fn item(id: Option<String>) -> Option<String> {
    id.filter(|i| addon::is_id(i))
}

/// The view of the add-on `name`, cleaned and cut to what the app shows.
fn view(name: &str, raw: RawView) -> AddOnView {
    let mut ids = HashSet::new();
    let lines = raw.menu.unwrap_or_default().into_iter();
    let menu = lines.filter_map(|l| match (l.heading, l.label) {
        (Some(heading), _) => Some(AddOnMenuLine {
            item: None,
            label: short(&heading),
            icon: None,
            off: None,
        }),
        (None, Some(label)) => Some(AddOnMenuLine {
            item: Some(item(l.item)?),
            label: short(&label),
            icon: item(l.icon),
            off: l.off.as_deref().map(long),
        }),
        (None, None) => None,
    });
    AddOnView {
        name: short(name),
        account: raw.account.map(|a| AddOnAccount {
            name: short(&a.name),
            detail: a.detail.as_deref().map(short),
        }),
        menu: menu.take(MAX_MENU).collect(),
        foot: raw.r#box.map(|b| AddOnBox {
            label: short(&b.label),
            value: b.value.as_deref().map(|v| clean(v, 24)),
            short: b.short.as_deref().map(|v| clean(v, 8)),
            tone: b.tone,
            note: b.note.as_deref().map(long),
            item: item(b.item),
        }),
        dialog: raw.dialog.map(|d| AddOnDialog {
            title: short(&d.title),
            text: long(&d.text),
            buttons: d
                .buttons
                .into_iter()
                .filter(|b| addon::is_id(&b.item))
                .take(MAX_BUTTONS)
                .map(|b| AddOnButton {
                    label: short(&b.label),
                    item: b.item,
                })
                .collect(),
            close: item(d.close),
        }),
        places: raw
            .places
            .unwrap_or_default()
            .into_iter()
            .filter(|p| addon::is_id(&p.id) && ids.insert(p.id.clone()))
            .take(MAX_PLACES)
            .map(|p| AddOnPlace {
                name: short(&p.name),
                icon: item(p.icon),
                off: p.off.as_deref().map(long),
                sandboxes: Vec::new(),
                projects: None,
                projects_old: None,
                // (A kind of a later add-on is left out.)
                library: p
                    .library
                    .unwrap_or_default()
                    .iter()
                    .filter_map(|kind| PlaceKind::deserialize(kind).ok())
                    .collect(),
                identities: p.identities.unwrap_or_default(),
                images: p.images.unwrap_or_default(),
                id: p.id,
            })
            .collect(),
    }
}

/// Only the first of each `id`.
pub fn once<T>(
    all: impl Iterator<Item = T>,
    id: impl Fn(&T) -> &String,
) -> impl Iterator<Item = T> {
    let mut seen = HashSet::new();
    all.filter(move |one| seen.insert(id(one).clone()))
}

/// One of a place's list; `None` when this app does not know it. An act or a
/// step of a later add-on is left out.
fn sandbox(mut raw: serde_json::Value) -> Option<AddOnSandbox> {
    if let Some(can) = raw.get_mut("can").and_then(|c| c.as_array_mut()) {
        let mut seen = Vec::new();
        can.retain(|act| {
            AddOnAct::deserialize(act).is_ok_and(|act| {
                let new = !seen.contains(&act);
                seen.push(act);
                new
            })
        });
    }
    if let Some(steps) = raw.get_mut("steps").and_then(|s| s.as_array_mut()) {
        steps.retain(|step| StartupStep::deserialize(step).is_ok());
    }
    let s: AddOnSandbox = serde_json::from_value(raw).ok()?;
    let text = |t: Option<String>| t.as_deref().map(short);
    // (The page shows times; anything else in their place would not be one.)
    let time = |t: Option<f64>| t.filter(|t| t.is_finite() && *t > 0.0);
    addon::is_id(&s.id).then(|| AddOnSandbox {
        name: short(&s.name),
        agent: text(s.agent),
        project: text(s.project),
        branch: text(s.branch),
        started_ms: time(s.started_ms),
        ends_ms: time(s.ends_ms),
        note: s.note.as_deref().map(long),
        problem: s.problem.as_deref().map(long),
        steps: once(s.steps.into_iter(), |step| &step.id)
            .take(MAX_STEPS)
            .map(|step| StartupStep {
                id: short(&step.id),
                label: short(&step.label),
                detail: step.detail.as_deref().map(long),
                ..step
            })
            .collect(),
        facts: once(s.facts.into_iter(), |f| &f.label)
            .take(MAX_FACTS)
            .map(|f| AddOnFact {
                label: short(&f.label),
                value: long(&f.value),
            })
            .collect(),
        ..s
    })
}

/// A name of a branch or an address goes back as it came: one that is too long is left out.
pub fn project(raw: serde_json::Value) -> Option<AddOnProject> {
    let p: AddOnProject = serde_json::from_value(raw).ok()?;
    let fits = |v: &str| !v.is_empty() && v.len() <= 1024 && !v.chars().any(char::is_control);
    let repositories = p.repositories.into_iter().filter(|r| fits(&r.address));
    addon::is_id(&p.id).then(|| AddOnProject {
        name: short(&p.name),
        revision: p.revision.filter(|r| addon::is_id(r)),
        agent: p.agent.as_deref().map(short),
        repositories: repositories
            .take(MAX_REPOSITORIES)
            .map(|r| AddOnProjectRepository {
                branch: r.branch.filter(|b| fits(b)),
                ..r
            })
            .collect(),
        last_used_ms: p.last_used_ms.filter(|t| t.is_finite() && *t > 0.0),
        ..p
    })
}

impl AddOnView {
    /// Whether a project can be made in `place` now.
    pub fn takes_projects(&self, place: &str) -> bool {
        let mut places = self.places.iter();
        places.any(|p| p.id == place && p.off.is_none() && p.projects.is_some())
    }

    /// Whether the entries of `kind` in `place` can be managed now.
    pub fn has_library(&self, place: &str, kind: PlaceKind) -> bool {
        let mut places = self.places.iter();
        places.any(|p| p.id == place && p.off.is_none() && p.library.contains(&kind))
    }

    pub fn has_identities(&self, place: &str) -> bool {
        let mut places = self.places.iter();
        places.any(|p| p.id == place && p.off.is_none() && p.identities)
    }

    pub fn takes_images(&self, place: &str) -> bool {
        let mut places = self.places.iter();
        places.any(|p| p.id == place && p.off.is_none() && p.images)
    }

    /// The project of a place behind the app's id of it, `<place>/<its id there>`.
    pub fn project(&self, id: &str) -> Option<&AddOnProject> {
        let (place, id) = id.split_once('/')?;
        let place = self.places.iter().find(|p| p.id == place)?;
        place.projects.iter().flatten().find(|p| p.id == id)
    }

    /// Whether the person can choose `id` in what is shown now.
    fn offers(&self, id: &str) -> bool {
        let id = Some(id);
        let dialog = self.dialog.as_ref();
        self.menu
            .iter()
            .any(|l| l.off.is_none() && l.item.as_deref() == id)
            || self.foot.as_ref().is_some_and(|b| b.item.as_deref() == id)
            || dialog.is_some_and(|d| d.buttons.iter().any(|b| Some(b.item.as_str()) == id))
    }

    /// Whether the person can do `act` with a sandbox of a place now.
    pub fn allows(&self, place: &str, sandbox: &str, act: AddOnAct) -> bool {
        self.places.iter().any(|p| {
            let mut own = p.sandboxes.iter();
            p.id == place && own.any(|s| s.id == sandbox && s.can.contains(&act))
        })
    }

    /// Whether a sandbox can be made in `place` now.
    pub fn usable(&self, place: &str) -> bool {
        self.places.iter().any(|p| p.id == place && p.off.is_none())
    }

    fn closes_with(&self, id: &str) -> bool {
        let dialog = self.dialog.as_ref();
        dialog.is_some_and(|d| d.close.as_deref() == Some(id))
    }
}

/// What the app does for its add-on.
pub trait Host: Send + Sync {
    fn show(&self, view: Option<&AddOnView>);
    fn notice(&self, notice: AddOnNotice);
    /// Open a checked page in the browser.
    fn open(&self, page: &url::Url);
    /// One line for the app's log.
    fn log(&self, line: &str);
}

/// Where add-ons are, and what the app takes.
pub struct Cfg {
    pub dirs: Vec<PathBuf>,
    pub trust: Trust,
    pub system: String,
    /// `$NANOSB_HOME`.
    pub home: PathBuf,
}

impl Cfg {
    pub fn seen(&self) -> PathBuf {
        self.home.join("desktop").join(addon::SEEN_FILE)
    }
}

/// Why a question has no answer.
#[derive(Debug, PartialEq, Eq)]
pub enum Fault {
    /// The add-on's words for the person, or the app's.
    Refused(String),
    /// The add-on's words, when it can't say whether it was done.
    Unsure(String),
    /// A refusal that also ends the request, whatever came of earlier tries.
    Over(String),
    /// A refusal, because it isn't any more as the person saw it.
    Changed(String),
    /// Nothing came: what was asked may have been done.
    Silent,
}

/// What came to a question.
enum Said {
    Progress(String),
    Answer(Result<serde_json::Value, Fault>),
}

pub const SILENT: &str = "The add-on does not answer.";

/// The one add-on of the app.
#[derive(Default)]
pub struct Runner(Mutex<Now>);

#[derive(Default)]
struct Now {
    view: Option<AddOnView>,
    /// To the program's input; dropped, the input closes and the program ends.
    to: Option<SyncSender<String>>,
    /// When the person last chose something that has opened no page yet.
    chosen: Option<Instant>,
    noticed: Option<Instant>,
    /// The last list of each place.
    lists: BTreeMap<String, Vec<AddOnSandbox>>,
    /// The last projects of each place, and why they may be old.
    projects: BTreeMap<String, (Vec<AddOnProject>, Option<String>)>,
    /// Questions without an answer yet; dropped when the add-on ends.
    asked: HashMap<u64, Sender<Said>>,
    last_id: u64,
    focused: bool,
    /// The links of the last answers, which the person can choose as well.
    links: VecDeque<String>,
}

impl Now {
    /// Never waits: a program that does not read misses the line (`false`).
    fn tell(&self, line: &serde_json::Value) -> bool {
        self.to
            .as_ref()
            .is_some_and(|to| to.try_send(line.to_string()).is_ok())
    }
}

impl Runner {
    fn lock(&self) -> MutexGuard<'_, Now> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn view(&self) -> Option<AddOnView> {
        self.lock().view.clone()
    }

    /// The person chose `id`; what is not on screen (any more) is dropped.
    /// `false` when the add-on does not take it.
    pub fn choose(&self, id: &str) -> bool {
        let mut now = self.lock();
        let Some(view) = &now.view else { return true };
        let linked = now.links.iter().any(|l| l == id);
        let (offered, closes) = (view.offers(id) || linked, view.closes_with(id));
        if !offered && !closes {
            return true;
        }
        let taken = now.tell(&serde_json::json!({ "is": "chosen", "item": id }));
        // Closing a dialog asks for no page.
        now.chosen = (taken && offered).then(Instant::now);
        taken
    }

    /// An answer that is shown has these links.
    pub fn link(&self, items: impl IntoIterator<Item = String>) {
        let links = &mut self.lock().links;
        for item in items {
            links.retain(|l| *l != item);
            links.push_back(item);
        }
        let old = links.len().saturating_sub(MAX_LINKS);
        links.drain(..old);
    }

    /// Ask the add-on what `line` says, if it is `offered` now, and wait for the
    /// answer: at most `limit`, and as long again after each `progress`.
    pub fn ask(
        &self,
        offered: impl FnOnce(&AddOnView) -> bool,
        mut line: serde_json::Value,
        limit: Duration,
        progress: &dyn Fn(&str),
    ) -> Result<serde_json::Value, Fault> {
        let (id, said) = {
            let mut now = self.lock();
            if !now.view.as_ref().is_some_and(offered) {
                return Err(Fault::Refused("This isn't possible any more.".into()));
            }
            now.last_id += 1;
            let id = now.last_id;
            line["is"] = "ask".into();
            line["id"] = id.into();
            if !now.tell(&line) {
                return Err(Fault::Silent);
            }
            let (to, said) = channel();
            now.asked.insert(id, to);
            (id, said)
        };
        loop {
            match said.recv_timeout(limit) {
                Ok(Said::Progress(text)) => progress(&text),
                Ok(Said::Answer(answer)) => return answer,
                Err(_) => {
                    self.lock().asked.remove(&id);
                    return Err(Fault::Silent);
                }
            }
        }
    }

    pub fn offers(&self, place: &str, sandbox: &str, act: AddOnAct) -> bool {
        let now = self.lock();
        now.view
            .as_ref()
            .is_some_and(|v| v.allows(place, sandbox, act))
    }

    /// Do `act` with a sandbox of a place.
    pub fn act(&self, place: &str, sandbox: &str, act: AddOnAct) -> Result<(), Fault> {
        let line = serde_json::json!({ "do": act, "place": place, "sandbox": sandbox });
        let offered = |view: &AddOnView| act.is_done() && view.allows(place, sandbox, act);
        let done = match act {
            AddOnAct::Page | AddOnAct::Allow => self.ask_page(offered, line, ANSWER, &|_| {}),
            _ => self.ask(offered, line, ANSWER, &|_| {}),
        };
        done.map(drop)
    }

    /// Ask for something that opens a page, which comes before the answer.
    pub fn ask_page(
        &self,
        offered: impl Fn(&AddOnView) -> bool,
        line: serde_json::Value,
        limit: Duration,
        progress: &dyn Fn(&str),
    ) -> Result<serde_json::Value, Fault> {
        {
            let mut now = self.lock();
            if now.view.as_ref().is_some_and(&offered) {
                now.chosen = Some(Instant::now());
            }
        }
        let answer = self.ask(offered, line, limit, progress);
        self.lock().chosen = None;
        answer
    }

    /// Delete a saved conversation of the agent in a sandbox of a place.
    pub fn forget(&self, place: &str, sandbox: &str, session: &str) -> Result<(), Fault> {
        let line = serde_json::json!({ "do": "forget", "place": place, "sandbox": sandbox, "session": session });
        let offered = |view: &AddOnView| view.allows(place, sandbox, AddOnAct::Sessions);
        self.ask(offered, line, ANSWER, &|_| {}).map(drop)
    }

    /// Put the last lists into the view, and show it when it changed.
    fn update(&self, change: impl FnOnce(&mut Now), host: &dyn Host) {
        let mut now = self.lock();
        let before = now.view.clone();
        change(&mut now);
        let Now {
            view,
            lists,
            projects,
            ..
        } = &mut *now;
        let Some(next) = view else { return };
        // One that comes back may be another person's by then.
        lists.retain(|id, _| next.places.iter().any(|p| p.id == *id));
        projects.retain(|id, _| next.places.iter().any(|p| p.id == *id));
        for place in &mut next.places {
            place.sandboxes = lists.get(&place.id).cloned().unwrap_or_default();
            let (its, old) = projects.get(&place.id).cloned().unzip();
            (place.projects, place.projects_old) = (its, old.flatten());
        }
        if before.as_ref() != Some(next) {
            let next = next.clone();
            drop(now);
            host.show(Some(&next));
        }
    }

    pub fn focus(&self, on: bool) {
        let mut now = self.lock();
        if now.focused != on {
            now.focused = on;
            now.tell(&serde_json::json!({ "is": "focus", "on": on }));
        }
    }

    /// Whether a page may open now; each thing chosen opens one.
    fn take_choice(&self) -> bool {
        let mut now = self.lock();
        now.focused && now.chosen.take().is_some_and(|at| at.elapsed() < OPENS)
    }

    /// Start the add-on and keep it running; returns when there is none or it
    /// keeps ending.
    pub fn run(&self, cfg: &Cfg, host: &dyn Host) {
        let mut again = AGAIN.iter();
        loop {
            // Checked again before every start.
            let found = addon::newest(
                &cfg.dirs,
                &cfg.trust,
                &cfg.system,
                &cfg.seen(),
                |dir, why| {
                    host.log(&format!("add-on in {} not started: {why}", dir.display()));
                },
            );
            let Some(addon) = found else { return };
            let started = Instant::now();
            if let Err(why) = self.run_once(cfg, &addon, host) {
                host.log(&format!("add-on ended: {why}"));
            }
            {
                let mut now = self.lock();
                *now = Now {
                    focused: now.focused,
                    ..Now::default()
                };
            }
            host.show(None);
            if started.elapsed() > STEADY {
                again = AGAIN.iter();
            }
            let Some(wait) = again.next() else { return };
            std::thread::sleep(if cfg!(test) { *wait / 100 } else { *wait });
        }
    }

    fn run_once(&self, cfg: &Cfg, addon: &AddOn, host: &dyn Host) -> Result<(), String> {
        let mut running = start(&addon.program, &cfg.home, &["--format", "1"])?;
        let to = running.input()?;
        let lines = running.output()?;
        {
            let mut now = self.lock();
            now.to = Some(to);
            now.tell(&serde_json::json!({
                "is": "hello", "format": FORMAT, "app": env!("CARGO_PKG_VERSION"),
            }));
            let on = now.focused;
            now.tell(&serde_json::json!({ "is": "focus", "on": on }));
        }
        let first = lines
            .recv_timeout(READY)
            .map_err(|_| "it did not say that it is ready")?;
        match serde_json::from_str(&first) {
            Ok(Line::Ready { format: FORMAT }) => {}
            _ => return Err("its first line is not one this app reads".into()),
        }
        addon::note_seen(&cfg.seen(), addon).map_err(|e| format!("{}: {e}", addon::SEEN_FILE))?;
        let mut second = (Instant::now(), 0);
        for line in lines {
            if second.0.elapsed() >= Duration::from_secs(1) {
                second = (Instant::now(), 0);
            }
            second.1 += 1;
            if second.1 > LINES_A_SECOND {
                std::thread::sleep(Duration::from_secs(1).saturating_sub(second.0.elapsed()));
            }
            // (A line this app does not read is skipped.)
            if let Ok(line) = serde_json::from_str(&line) {
                self.take(line, addon, host);
            }
        }
        Err("its output closed".into())
    }

    fn take(&self, line: Line, addon: &AddOn, host: &dyn Host) {
        let name = &addon.manifest.name;
        match line {
            Line::View(raw) => {
                let next = view(name, *raw);
                self.update(|now| now.view = Some(next), host);
            }
            Line::Sandboxes { place, list } => {
                let list = once(list.into_iter().filter_map(sandbox), |s| &s.id);
                let list = list.take(MAX_SANDBOXES).collect();
                self.update(
                    |now| {
                        // Only for a place shown: the lists stay as few as those.
                        let shown = now.view.as_ref();
                        if shown.is_some_and(|v| v.places.iter().any(|p| p.id == place)) {
                            now.lists.insert(place, list);
                        }
                    },
                    host,
                );
            }
            Line::Projects { place, list, old } => {
                let list = once(list.into_iter().filter_map(project), |p| &p.id);
                let list = list.take(MAX_PROJECTS).collect();
                let old = old.as_deref().map(long);
                self.update(
                    |now| {
                        let shown = now.view.as_ref();
                        if shown.is_some_and(|v| v.places.iter().any(|p| p.id == place)) {
                            now.projects.insert(place, (list, old));
                        }
                    },
                    host,
                );
            }
            Line::Answer {
                id,
                ok,
                error,
                unsure,
                over,
                changed,
            } => {
                if let Some(to) = self.lock().asked.remove(&id) {
                    let answer = match error.as_deref().map(long) {
                        None => Ok(ok),
                        Some(why) if unsure => Err(Fault::Unsure(why)),
                        Some(why) if over => Err(Fault::Over(why)),
                        Some(why) if changed => Err(Fault::Changed(why)),
                        Some(why) => Err(Fault::Refused(why)),
                    };
                    to.send(Said::Answer(answer)).ok();
                }
            }
            Line::Progress { id, text } => {
                if let Some(to) = self.lock().asked.get(&id) {
                    to.send(Said::Progress(short(&text))).ok();
                }
            }
            Line::Notice {
                tone,
                title,
                detail,
            } => {
                let mut now = self.lock();
                if now.noticed.is_some_and(|at| at.elapsed() < NOTICES) {
                    return;
                }
                now.noticed = Some(Instant::now());
                drop(now);
                host.notice(AddOnNotice {
                    name: short(name),
                    tone,
                    title: short(&title),
                    detail: detail.as_deref().map(long),
                });
            }
            // (The address is not logged: it can be a secret.)
            Line::Open { page } => {
                match addon::may_open(addon, &page).filter(|_| self.take_choice()) {
                    Some(url) => host.open(&url),
                    None => host.log("a page of the add-on was not opened"),
                }
            }
            Line::Ready { .. } | Line::Other => {}
        }
    }
}

/// A started program; dropped, it is ended.
pub struct Running(Child);

impl Drop for Running {
    fn drop(&mut self) {
        // It ended by itself, or is ended here: nothing to report either way.
        self.0.kill().ok();
        self.0.wait().ok();
    }
}

pub fn start(program: &Path, home: &Path, args: &[&str]) -> Result<Running, String> {
    let mut command = crate::tools::command(program);
    command.env_clear();
    for name in KEPT {
        if let Some(value) = std::env::var_os(name) {
            command.env(name, value);
        }
    }
    command
        .args(args)
        .env("PATH", system_path())
        .env("NANOSB_HOME", home)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map(Running)
        .map_err(|e| format!("it could not be started: {e}"))
}

impl Running {
    /// Lines to the program, written on a thread of their own.
    pub fn input(&mut self) -> Result<SyncSender<String>, String> {
        let mut stdin = self.0.stdin.take().ok_or("it has no input")?;
        let (to, lines) = sync_channel::<String>(64);
        thread("addon-write", move || {
            for line in lines {
                if writeln!(stdin, "{line}")
                    .and_then(|()| stdin.flush())
                    .is_err()
                {
                    break;
                }
            }
        })?;
        Ok(to)
    }

    /// The program's lines, read no faster than they are taken.
    pub fn output(&mut self) -> Result<Receiver<String>, String> {
        let stdout = self.0.stdout.take().ok_or("it has no output")?;
        let (to, lines) = sync_channel(16);
        thread("addon-read", move || {
            let mut out = BufReader::new(stdout);
            while let Some(line) = next_line(&mut out) {
                if to.send(line).is_err() {
                    break;
                }
            }
        })?;
        Ok(lines)
    }
}

pub fn thread(name: &str, work: impl FnOnce() + Send + 'static) -> Result<(), String> {
    std::thread::Builder::new()
        .name(name.into())
        .spawn(work)
        .map(drop)
        .map_err(|e| e.to_string())
}

/// The next line; `None` at the end, or at one that is too long.
fn next_line(out: &mut BufReader<ChildStdout>) -> Option<String> {
    let mut line = Vec::new();
    out.take(MAX_LINE).read_until(b'\n', &mut line).ok()?;
    if line.pop() != Some(b'\n') {
        return None;
    }
    // (Not text: a line no one reads.)
    Some(String::from_utf8(line).unwrap_or_default())
}

#[cfg(test)]
#[path = "addon_run_tests.rs"]
mod tests;
