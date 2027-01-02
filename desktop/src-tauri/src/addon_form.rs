//! What one of the add-on's places asks for a new sandbox, and the questions
//! for it ([`crate::addon_run`]).

use std::collections::BTreeMap;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use ts_rs::TS;

use crate::addon;
use crate::addon_project::Repository;
use crate::addon_run::{long, once, short, AddOnView, Fault, Runner, ANSWER};
use crate::extra_volumes::ExtraVolume;

pub const MAX_FIELDS: usize = 16;
const MAX_CHOICES: usize = 100;
const MAX_NOTES: usize = 8;
/// Of one kind that a sandbox can get.
const MAX_ENTRIES: usize = 500;
const MAX_VOLUMES: usize = 200;
const MAX_LINKS: usize = 4;
/// Of the text of one `lines` field.
const MAX_LINES: usize = 128 * 1024;
/// How long a create may say nothing.
pub const SILENCE: Duration = Duration::from_secs(if cfg!(test) { 2 } else { 120 });

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
#[serde(untagged)]
pub enum AddOnValue {
    On(bool),
    Text(String),
}

pub type Values = BTreeMap<String, AddOnValue>;

/// What the person ticked or unticked of what a sandbox gets, by its id.
pub type Picks = BTreeMap<String, bool>;

/// Variables only for one sandbox. They can be secrets, so only a create has them.
pub type Variables = BTreeMap<String, String>;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
#[serde(rename_all = "snake_case")]
pub enum AddOnFieldKind {
    Choice,
    Text,
    /// A text of more than one line.
    Lines,
    Switch,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct AddOnOption {
    pub value: String,
    pub label: String,
    /// It is shown, but can't be picked. The field's `help` says why.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[ts(optional, as = "Option<bool>")]
    pub disabled: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct AddOnField {
    pub id: String,
    pub label: String,
    pub help: Option<String>,
    pub kind: AddOnFieldKind,
    #[serde(default)]
    pub choices: Vec<AddOnOption>,
    pub value: Option<AddOnValue>,
    /// Why this value can't be used.
    #[serde(default)]
    pub problem: Option<String>,
    /// A page of the place that says more.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub link: Option<AddOnLink>,
}

/// Who can read a repository, as the place sees it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
#[serde(rename_all = "snake_case")]
pub enum AddOnAccess {
    Public,
    Private,
    None,
}

/// What the place knows of a repository that the app listed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct AddOnRepositoryFacts {
    pub address: String,
    /// `None`: not known, and `problem` says why.
    pub access: Option<AddOnAccess>,
    #[serde(default)]
    pub branches: Vec<String>,
    /// The branch it starts from when none is picked.
    pub base: Option<String>,
    pub problem: Option<String>,
    /// Opens the place's page where the person gives it access.
    pub give: Option<AddOnLink>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
#[serde(rename_all = "snake_case")]
pub enum AddOnGetsKind {
    Skills,
    Mcp,
    Variables,
    Artifacts,
}

/// One entry that a sandbox of the place can get. Never its value.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct AddOnGetsEntry {
    pub id: String,
    pub name: String,
    pub about: Option<String>,
    #[serde(default)]
    pub secret: bool,
    /// Who gets it anyway.
    pub given: Option<String>,
    pub on: bool,
    /// Only one of those with the same slot can be on.
    pub slot: Option<String>,
    /// Why it can't be changed here.
    #[serde(default)]
    pub held: Option<String>,
}

/// One kind of what a sandbox gets.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct AddOnGets {
    pub kind: AddOnGetsKind,
    /// Why nothing of it can be chosen here.
    pub off: Option<String>,
    #[serde(default)]
    pub entries: Vec<AddOnGetsEntry>,
}

/// A volume of the place that a sandbox can get beside its home.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct AddOnVolume {
    /// What the place calls it: the name of an [`ExtraVolume`].
    pub value: String,
    pub label: String,
    /// Why it can only be read now.
    pub held: Option<String>,
}

/// A page of the place's web app that helps with the form. Its `item` goes to `addon_choose`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct AddOnLink {
    pub item: String,
    pub label: String,
}

/// The place's part of the New sandbox form.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct AddOnForm {
    pub fields: Vec<AddOnField>,
    pub notes: Vec<String>,
    /// Why no sandbox can be made with these values.
    pub problem: Option<String>,
    /// Of those that were asked for, under their own address.
    pub repositories: Vec<AddOnRepositoryFacts>,
    /// Those that only this computer has, so no place can use them.
    pub only_here: Vec<String>,
    /// How many of them one sandbox takes.
    pub most: u32,
    /// What it costs with these values.
    pub cost: Option<String>,
    /// It starts with a copy of the home volume that is chosen, as that is in use.
    pub copies: bool,
    /// It takes variables only for this sandbox.
    pub variables: bool,
    /// What it gets. Empty: the place says nothing of it.
    pub gets: Vec<AddOnGets>,
    /// What can be an extra volume. `None`: it takes none.
    pub volumes: Option<Vec<AddOnVolume>>,
    /// What is wrong with an extra volume, by its name.
    pub extras_problem: BTreeMap<String, String>,
    pub links: Vec<AddOnLink>,
    /// What of the repositories stays on this computer (the app's own words).
    pub stays: Vec<String>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct RawForm {
    fields: Vec<Value>,
    notes: Vec<String>,
    problem: Option<String>,
    repositories: Vec<Value>,
    most: Option<u32>,
    cost: Option<String>,
    copies: bool,
    variables: bool,
    gets: Vec<Value>,
    volumes: Option<Vec<Value>>,
    extras_problem: BTreeMap<String, String>,
    links: Vec<Value>,
}

/// Its name goes back as it came: one that is too long is left out.
fn volume(raw: Value) -> Option<AddOnVolume> {
    let v: AddOnVolume = serde_json::from_value(raw).ok()?;
    let fits =
        !v.value.is_empty() && v.value.len() <= 256 && !v.value.chars().any(char::is_control);
    fits.then(|| AddOnVolume {
        label: short(&v.label),
        held: v.held.as_deref().map(long),
        value: v.value,
    })
}

fn link(raw: Value) -> Option<AddOnLink> {
    checked(serde_json::from_value(raw).ok()?)
}

fn checked(l: AddOnLink) -> Option<AddOnLink> {
    addon::is_id(&l.item).then(|| AddOnLink {
        label: short(&l.label),
        item: l.item,
    })
}

/// A name of a branch goes back as it came: one that is too long is left out.
fn repository(raw: Value) -> Option<AddOnRepositoryFacts> {
    let r: AddOnRepositoryFacts = serde_json::from_value(raw).ok()?;
    let fits = |v: &String| v.len() <= 256 && !v.chars().any(char::is_control);
    let branches = r.branches.into_iter().filter(fits);
    Some(AddOnRepositoryFacts {
        branches: branches.take(MAX_CHOICES).collect(),
        base: r.base.filter(fits),
        problem: r.problem.as_deref().map(long),
        give: r.give.and_then(checked),
        ..r
    })
}

/// `None` for a kind this app does not know.
pub fn gets(raw: Value) -> Option<AddOnGets> {
    let g: AddOnGets = serde_json::from_value(raw).ok()?;
    let entries = once(g.entries.into_iter().filter(|e| addon::is_id(&e.id)), |e| {
        &e.id
    });
    Some(AddOnGets {
        off: g.off.as_deref().map(long),
        entries: entries
            .take(MAX_ENTRIES)
            .map(|e| AddOnGetsEntry {
                name: short(&e.name),
                about: e.about.as_deref().map(long),
                given: e.given.as_deref().map(short),
                held: e.held.as_deref().map(long),
                ..e
            })
            .collect(),
        ..g
    })
}

/// `None` for a field this app does not know.
pub fn field(raw: Value) -> Option<AddOnField> {
    let f: AddOnField = serde_json::from_value(raw).ok()?;
    // (A choice's value goes back as it came: one that is too long is left out.)
    let fits = |v: &str| v.len() <= 256 && !v.chars().any(char::is_control);
    // (Longer than a place may take, so that it can say so.)
    let long_fits = |v: &str| v.len() <= MAX_LINES && !v.contains('\0');
    let choices = f.choices.into_iter().filter(|c| fits(&c.value));
    let known = match (f.kind, &f.value) {
        (_, None) => true,
        (AddOnFieldKind::Switch, Some(v)) => matches!(v, AddOnValue::On(_)),
        (AddOnFieldKind::Lines, Some(v)) => matches!(v, AddOnValue::Text(t) if long_fits(t)),
        (_, Some(v)) => matches!(v, AddOnValue::Text(t) if fits(t)),
    };
    (addon::is_id(&f.id) && known).then(|| AddOnField {
        label: short(&f.label),
        help: f.help.as_deref().map(long),
        problem: f.problem.as_deref().map(long),
        link: f.link.and_then(checked),
        choices: choices
            .take(MAX_CHOICES)
            .map(|c| AddOnOption {
                label: short(&c.label),
                ..c
            })
            .collect(),
        ..f
    })
}

/// A new sandbox as the person asks for it.
pub struct Wanted<'a> {
    pub place: &'a str,
    pub agent: &'a str,
    /// The place's own id of the project it belongs to; none: to no project.
    pub project: Option<&'a str>,
    /// The project's, and those only for this sandbox.
    pub repositories: &'a [Repository],
    /// The project's home volume on this computer.
    pub home_volume: Option<&'a str>,
    /// The person asks to look again at what could not be read.
    pub again: bool,
    pub values: &'a Values,
    pub picks: &'a Picks,
    pub extras: &'a [ExtraVolume],
}

impl Wanted<'_> {
    fn ask(
        &self,
        runner: &Runner,
        mut line: Value,
        limit: Duration,
        progress: &dyn Fn(&str),
    ) -> Result<Value, Fault> {
        line["place"] = json!(self.place);
        line["agent"] = json!(self.agent);
        line["project"] = json!(self.project);
        line["repositories"] = json!(self.repositories);
        line["home_volume"] = json!(self.home_volume);
        line["values"] = json!(self.values);
        line["picks"] = json!(self.picks);
        line["extras"] = json!(self.extras);
        let offered = |view: &AddOnView| view.usable(self.place);
        // (A launch can need a yes on a page of the place first.)
        match line["do"] == "create" {
            true => runner.ask_page(offered, line, limit, progress),
            false => runner.ask(offered, line, limit, progress),
        }
    }

    pub fn form(&self, runner: &Runner) -> Result<AddOnForm, Fault> {
        let got = self.ask(
            runner,
            json!({ "do": "form", "again": self.again }),
            ANSWER,
            &|_| {},
        )?;
        let raw: RawForm = serde_json::from_value(got).map_err(|_| Fault::Silent)?;
        let fields = once(raw.fields.into_iter().filter_map(field), |f| &f.id);
        let form = AddOnForm {
            fields: fields.take(MAX_FIELDS).collect(),
            notes: raw.notes.iter().take(MAX_NOTES).map(|n| long(n)).collect(),
            problem: raw.problem.as_deref().map(long),
            repositories: raw
                .repositories
                .into_iter()
                .filter_map(repository)
                .collect(),
            most: raw.most.unwrap_or(1).max(1),
            cost: raw.cost.as_deref().map(long),
            copies: raw.copies,
            variables: raw.variables,
            gets: raw.gets.into_iter().filter_map(gets).collect(),
            volumes: raw.volumes.map(|all| {
                let all = once(all.into_iter().filter_map(volume), |v| &v.value);
                all.take(MAX_VOLUMES).collect()
            }),
            extras_problem: raw
                .extras_problem
                .into_iter()
                .map(|(n, why)| (n, long(&why)))
                .collect(),
            links: raw
                .links
                .into_iter()
                .filter_map(link)
                .take(MAX_LINKS)
                .collect(),
            only_here: Vec::new(),
            stays: Vec::new(),
        };
        let gives = form.repositories.iter().filter_map(|r| r.give.as_ref());
        let more = form.fields.iter().filter_map(|f| f.link.as_ref());
        let links = gives.chain(more).chain(&form.links);
        runner.link(links.map(|l| l.item.clone()));
        Ok(form)
    }

    /// Make it, and get its id when the place says it. `request` stays the same until the add-on answered: it never
    /// makes two for one. `Fault::Silent` leaves open whether there is one.
    pub fn create(
        &self,
        runner: &Runner,
        request: &str,
        variables: &Variables,
        progress: &dyn Fn(&str),
    ) -> Result<Option<String>, Fault> {
        let line = json!({ "do": "create", "request": request, "variables": variables });
        let made = self.ask(runner, line, SILENCE, progress)?;
        let id = made["id"].as_str().filter(|id| addon::is_id(id));
        Ok(id.map(String::from))
    }
}
