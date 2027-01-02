//! The Secrets and Environment stores: reusable entries a sandbox either
//! gets by default or picks.
//!
//! **Entries.** Each store holds entries of one shape ([`Entry`]): a stable
//! random `id` (renaming keeps every sandbox's reference), a `name` unique in
//! its store, the `variable` it sets (both checked by the field rules in
//! [`crate::validation`], with the UI's messages), a `default` switch and `changed_ms`
//! (raised when the value, variable or default changes). Environment
//! entries are `settings.json` `env.entries` with their plain value; Secret
//! entries are `secrets.entries` without one: the value lives only in the
//! encrypted secret store under [`secret_account`]. No DTO carries a secret
//! value and nothing logs one.
//!
//! **Rules.** Two defaults never set the same variable (across both stores;
//! the second is refused, naming the first). A sandbox uses every default
//! it does not exclude plus every entry it picks ([`EntryPicks`],
//! [`effective`]); a picked entry beats a default for the same variable, and
//! ticking an entry unticks every other entry for its variable ([`tick`]).
//! Defaults become [`crate::new_agent::EnvLayers::app`] and picks
//! [`crate::new_agent::EnvLayers::sandbox`] ([`layers`]).

use std::collections::{BTreeMap, BTreeSet};

use chacha20poly1305::aead::Generate;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use ts_rs::TS;

use crate::env_vars::check_value;
use crate::error::{ApiError, ApiErrorCode};
use crate::keys::SecretStore;
use crate::new_agent::EnvLayers;
use crate::settings_store::{Settings, SettingsStore};

/// The longest entry name (characters).
pub const ENTRY_NAME_MAX: usize = 128;

fn conflict(msg: impl Into<String>) -> ApiError {
    ApiError::new(ApiErrorCode::Conflict, msg)
}

/// Which store.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "lowercase")]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub enum StoreKind {
    Env,
    Secret,
}

/// An entry as `settings.json` stores it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(default)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct Entry {
    /// 16 lowercase hex characters, never changed.
    pub id: String,
    /// Unique in its store.
    pub name: String,
    /// The environment variable it sets.
    pub variable: String,
    /// An Environment entry's value; always `None` for a Secret entry (its
    /// value is in the secret store).
    pub value: Option<String>,
    /// Every sandbox gets it unless it excludes it.
    pub default: bool,
    /// The projects whose new sandboxes get it ([`crate::project_gets`]).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    #[ts(as = "Option<Vec<String>>", optional)]
    pub projects: Vec<String>,
    /// When the value, variable or default last changed (ms since the epoch).
    #[ts(type = "number")]
    pub changed_ms: u64,
    /// Fields this app does not know (a newer app wrote them): kept as they
    /// are and written back unchanged.
    #[serde(flatten)]
    #[ts(skip)]
    pub extra: Map<String, Value>,
}

/// An entry as the store pages list it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct StoreEntry {
    pub id: String,
    pub name: String,
    pub variable: String,
    /// An Environment entry's value; always `None` for a Secret entry.
    pub value: Option<String>,
    pub default: bool,
    /// The projects whose new sandboxes get it ([`crate::project_gets`]).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    #[ts(as = "Option<Vec<String>>", optional)]
    pub projects: Vec<String>,
    #[ts(type = "number")]
    pub changed_ms: u64,
    /// A Secret entry whose value the secret store does not have.
    pub missing: bool,
    /// The sandboxes that use it.
    pub used_by: Vec<String>,
}

/// A store page: its entries and what the secret store is called.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct StoreList {
    pub entries: Vec<StoreEntry>,
    /// The secret store's name ("encrypted secret store").
    pub store: String,
}

/// An entry as the UI sends it (Add / Edit). A secret's value only ever
/// travels this way, and neither `Serialize` nor `Debug` shows a value.
#[derive(Clone, Default, PartialEq, Eq, Deserialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct EntryInput {
    /// `None` adds an entry; `Some` edits that one.
    pub id: Option<String>,
    pub name: String,
    pub variable: String,
    /// The value (required for a new entry; for a Secret edit `null` keeps
    /// the stored one, for an Environment edit it keeps the current one).
    pub value: Option<String>,
    pub default: bool,
}

impl Serialize for EntryInput {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeStruct;
        let mut st = s.serialize_struct("EntryInput", 5)?;
        st.serialize_field("id", &self.id)?;
        st.serialize_field("name", &self.name)?;
        st.serialize_field("variable", &self.variable)?;
        st.serialize_field("value", &None::<String>)?;
        st.serialize_field("default", &self.default)?;
        st.end()
    }
}

impl std::fmt::Debug for EntryInput {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("EntryInput")
            .field("id", &self.id)
            .field("name", &self.name)
            .field("variable", &self.variable)
            .field("value", &self.value.as_ref().map(|_| "<redacted>"))
            .field("default", &self.default)
            .finish()
    }
}

/// A sandbox's choices: entries it picks, and defaults it excludes (ids of
/// both stores; ids no entry has are ignored).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(default)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct EntryPicks {
    pub picked: Vec<String>,
    pub excluded: Vec<String>,
}

/// The entries a sandbox uses, by how they reach it.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Effective<'a> {
    /// Defaults it does not exclude, minus those a pick replaces.
    pub defaults: Vec<&'a Entry>,
    /// The entries it picks (at most one per variable).
    pub picked: Vec<&'a Entry>,
}

/// The secret store account of a Secret entry's value.
pub fn secret_account(id: &str) -> String {
    format!("secret:{id}")
}

/// Whether `id` looks like an entry id (16 lowercase hex characters).
pub fn valid_id(id: &str) -> bool {
    id.len() == 16 && id.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// An entry's Name as the field checks it ([`crate::validation::entry_name`],
/// the UI's message after `Name: `).
pub fn check_entry_name(name: &str) -> Result<(), String> {
    crate::validation::entry_name(name).map_err(|m| format!("Name: {m}"))
}

/// An entry's Variable as the field checks it
/// ([`crate::validation::entry_variable`], the UI's message after
/// `Variable: `).
pub fn check_entry_variable(variable: &str) -> Result<(), String> {
    crate::validation::entry_variable(variable).map_err(|m| format!("Variable: {m}"))
}

fn entries(s: &Settings, kind: StoreKind) -> &Vec<Entry> {
    match kind {
        StoreKind::Env => &s.env.entries,
        StoreKind::Secret => &s.secrets.entries,
    }
}

/// The merge patch that replaces `kind`'s entries.
fn entries_patch(kind: StoreKind, list: &[Entry]) -> Value {
    match kind {
        StoreKind::Env => serde_json::json!({ "env": { "entries": list } }),
        StoreKind::Secret => serde_json::json!({ "secrets": { "entries": list } }),
    }
}

fn epoch_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
        .unwrap_or(0)
}

/// A new random entry id (16 lowercase hex characters) for which `taken`
/// is false (also the one-time migration's, [`crate::entry_migrate`]).
pub(crate) fn random_id(taken: &dyn Fn(&str) -> bool) -> Result<String, ApiError> {
    loop {
        let bytes = <[u8; 8]>::try_generate().map_err(|e| {
            ApiError::internal(format!(
                "could not get random bytes from the system for an entry id: {e}"
            ))
        })?;
        let id: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
        if !taken(&id) {
            return Ok(id);
        }
    }
}

/// A new id no entry of either store has.
fn new_id(s: &Settings) -> Result<String, ApiError> {
    random_id(&|id| {
        s.env
            .entries
            .iter()
            .chain(&s.secrets.entries)
            .any(|e| e.id == id)
    })
}

fn store_err(name: &str, e: String) -> ApiError {
    conflict(format!("could not save {name} in the secret store: {e}"))
}

// ── Store pages ───────────────────────────────────────────────────────────

/// `kind`'s entries, in the order they were added.
pub fn list(settings: &SettingsStore, kind: StoreKind) -> Vec<Entry> {
    entries(&settings.get(), kind).clone()
}

/// `kind`'s entries as the store page lists them; `users(id)` names the
/// sandboxes that use an entry.
pub fn rows(
    settings: &SettingsStore,
    store: &dyn SecretStore,
    kind: StoreKind,
    users: &dyn Fn(&str) -> Vec<String>,
) -> Vec<StoreEntry> {
    let list = list(settings, kind);
    let present = match kind {
        StoreKind::Env => Default::default(),
        StoreKind::Secret => {
            let accounts: Vec<String> = list.iter().map(|e| secret_account(&e.id)).collect();
            store.present(&accounts).unwrap_or_default()
        }
    };
    list.into_iter()
        .map(|e| StoreEntry {
            missing: kind == StoreKind::Secret && !present.contains(&secret_account(&e.id)),
            used_by: users(&e.id),
            id: e.id,
            name: e.name,
            variable: e.variable,
            value: e.value,
            default: e.default,
            projects: e.projects,
            changed_ms: e.changed_ms,
        })
        .collect()
}

/// Add (`input.id == None`) or edit an entry and return it as saved.
///
/// Refused (`Conflict`): an invalid name or variable, a name its store
/// already has, a second default for a variable (naming the first), a new
/// entry without a value, or a Variable change that would make a sandbox
/// pick two entries for one variable. `pickers(id)` names the sandboxes
/// whose `picks.picked` holds `id` (defaults are not counted: a pick wins
/// over a default for its variable, so editing a picked entry onto a
/// variable a default sets, or turning an entry into a default that some
/// sandbox replaces with a pick, is allowed). It is called before the
/// settings lock is taken, so it may read the settings. A Secret value is
/// written to the secret store before `settings.json`; a failed settings
/// write undoes it.
pub fn save(
    settings: &SettingsStore,
    store: &dyn SecretStore,
    kind: StoreKind,
    input: EntryInput,
    pickers: &dyn Fn(&str) -> Vec<String>,
) -> Result<Entry, ApiError> {
    check_entry_name(&input.name).map_err(conflict)?;
    check_entry_variable(&input.variable).map_err(conflict)?;
    if let Some(v) = &input.value {
        check_value(&input.variable, v).map_err(conflict)?;
    }
    if kind == StoreKind::Secret && input.value.as_deref() == Some("") {
        return Err(conflict(format!("type a value for {}", input.name)));
    }

    // Who picks what, asked before the settings lock is taken (`pickers`
    // may read the settings itself): only for an edit that changes the
    // Variable.
    let mut picked_by: BTreeMap<String, Vec<String>> = BTreeMap::new();
    if let Some(id) = &input.id {
        let s = settings.get();
        let all: Vec<&Entry> = s.env.entries.iter().chain(&s.secrets.entries).collect();
        if all
            .iter()
            .any(|e| &e.id == id && e.variable != input.variable)
        {
            for e in all
                .iter()
                .filter(|e| &e.id == id || e.variable == input.variable)
            {
                picked_by.insert(e.id.clone(), pickers(&e.id));
            }
        }
    }
    let pickers_of = |id: &str| picked_by.get(id).cloned().unwrap_or_default();

    // What the secret store held before, to undo a failed save.

    let mut undo: Option<(String, Option<String>)> = None;
    let mut saved: Option<Entry> = None;
    let result = settings.update_with(|cur| {
        let mut list = entries(cur, kind).clone();
        let current = match &input.id {
            Some(id) => Some(list.iter().position(|e| &e.id == id).ok_or_else(|| {
                ApiError::new(
                    ApiErrorCode::NotFound,
                    format!("{} no longer exists", input.name),
                )
            })?),
            None => None,
        };
        let others = || {
            cur.env
                .entries
                .iter()
                .chain(&cur.secrets.entries)
                .filter(|e| input.id.as_ref() != Some(&e.id))
        };
        if list
            .iter()
            .any(|e| e.name == input.name && input.id.as_ref() != Some(&e.id))
        {
            return Err(conflict(format!("{} exists", input.name)));
        }
        if input.default {
            if let Some(first) = others().find(|e| e.default && e.variable == input.variable) {
                return Err(conflict(format!(
                    "{} already sets {} for all sandboxes; turn its default off first",
                    first.name, input.variable
                )));
            }
        }
        let old = current.map(|i| list[i].clone());
        if let Some(old) = &old {
            if old.variable != input.variable {
                let mine: BTreeSet<String> = pickers_of(&old.id).into_iter().collect();
                for other in others().filter(|e| e.variable == input.variable) {
                    let both: Vec<String> = pickers_of(&other.id)
                        .into_iter()
                        .filter(|u| mine.contains(u))
                        .collect();
                    if !both.is_empty() {
                        return Err(conflict(format!(
                            "{} would pick {} twice ({} and {}); untick one there first",
                            both.join(", "),
                            input.variable,
                            other.name,
                            input.name
                        )));
                    }
                }
            }
        }

        let (value, value_changed) = match kind {
            StoreKind::Env => {
                let value = match (&input.value, &old) {
                    (Some(v), _) => v.clone(),
                    (None, Some(old)) => old.value.clone().unwrap_or_default(),
                    (None, None) => {
                        return Err(conflict(format!("type a value for {}", input.name)))
                    }
                };
                let changed = old
                    .as_ref()
                    .is_none_or(|o| o.value.as_deref() != Some(&value));
                (Some(value), changed)
            }
            StoreKind::Secret => {
                let id = old.as_ref().map(|o| o.id.clone());
                let changed = match (&input.value, &id) {
                    (None, None) => {
                        return Err(conflict(format!("type a value for {}", input.name)))
                    }
                    (None, Some(_)) => false,
                    (Some(_), None) => true,
                    (Some(v), Some(id)) => {
                        let before = store
                            .get(&secret_account(id))
                            .map_err(|e| store_err(&input.name, e))?;
                        let changed = before.as_deref() != Some(v);
                        if changed {
                            undo = Some((id.clone(), before));
                        }
                        changed
                    }
                };
                (None, changed)
            }
        };

        let now = epoch_ms();
        let next = match &old {
            Some(old) => {
                let changed =
                    value_changed || old.variable != input.variable || old.default != input.default;
                Entry {
                    name: input.name.clone(),
                    variable: input.variable.clone(),
                    value,
                    default: input.default,
                    changed_ms: if changed {
                        now.max(old.changed_ms + 1)
                    } else {
                        old.changed_ms
                    },
                    ..old.clone()
                }
            }
            None => Entry {
                id: new_id(cur)?,
                name: input.name.clone(),
                variable: input.variable.clone(),
                value,
                default: input.default,
                projects: Vec::new(),
                changed_ms: now,
                extra: Map::new(),
            },
        };
        if kind == StoreKind::Secret && value_changed {
            let account = secret_account(&next.id);
            if old.is_none() {
                undo = Some((next.id.clone(), None));
            }
            let v = input.value.as_deref().unwrap_or_default();
            store
                .set(&account, v)
                .map_err(|e| store_err(&input.name, e))?;
        }
        match current {
            Some(i) => list[i] = next.clone(),
            None => list.push(next.clone()),
        }
        saved = Some(next);
        Ok(entries_patch(kind, &list))
    });
    match result {
        Ok(_) => saved.ok_or_else(|| ApiError::internal("the entry was not saved")),
        Err(e) => {
            // Put the secret store back as it was (best effort: the save's
            // own error is what the user needs).
            if let Some((id, before)) = undo {
                let account = secret_account(&id);
                match before {
                    Some(v) => store.set(&account, &v).ok(),
                    None => store.remove(&account).ok().map(|_| ()),
                };
            }
            Err(e)
        }
    }
}

/// Delete `kind`'s entries `ids` (every id must exist, else `NotFound` and
/// nothing changes): `settings.json` first, then the Secret values.
pub fn delete(
    settings: &SettingsStore,
    store: &dyn SecretStore,
    kind: StoreKind,
    ids: &[String],
) -> Result<(), ApiError> {
    let mut gone: Vec<Entry> = Vec::new();
    settings.update_with(|cur| {
        let list = entries(cur, kind);
        if let Some(id) = ids.iter().find(|id| !list.iter().any(|e| &e.id == *id)) {
            return Err(ApiError::new(
                ApiErrorCode::NotFound,
                format!("entry {id} no longer exists"),
            ));
        }
        let (out, keep): (Vec<Entry>, Vec<Entry>) =
            list.iter().cloned().partition(|e| ids.contains(&e.id));
        gone = out;
        Ok(entries_patch(kind, &keep))
    })?;
    if kind == StoreKind::Secret {
        // Every value, even after a failure; each failure is named.
        let failed: Vec<String> = gone
            .iter()
            .filter_map(|e| {
                store
                    .remove(&secret_account(&e.id))
                    .err()
                    .map(|err| format!("{} ({err})", e.name))
            })
            .collect();
        if !failed.is_empty() {
            return Err(conflict(format!(
                "deleted, but these stored values were not: {}",
                failed.join(", ")
            )));
        }
    }
    Ok(())
}

// ── A sandbox's set ───────────────────────────────────────────────────────

/// The entries a sandbox with `picks` uses: every default not excluded,
/// plus every picked entry; a pick replaces a default for the same variable,
/// and each variable comes from one entry (the first).
pub fn effective<'a>(env: &'a [Entry], secrets: &'a [Entry], picks: &EntryPicks) -> Effective<'a> {
    let find = |id: &str| env.iter().chain(secrets).find(|e| e.id == id);
    let mut vars: BTreeSet<&str> = BTreeSet::new();
    let mut picked = Vec::new();
    for e in picks.picked.iter().filter_map(|id| find(id)) {
        if vars.insert(e.variable.as_str()) {
            picked.push(e);
        }
    }
    let mut defaults = Vec::new();
    for e in env.iter().chain(secrets) {
        let used = e.default && !picks.excluded.contains(&e.id) && !picks.picked.contains(&e.id);
        if used && vars.insert(e.variable.as_str()) {
            defaults.push(e);
        }
    }
    Effective { defaults, picked }
}

/// Why a new sandbox's `picks` can't be read as [`effective`] would
/// (instead of quietly dropping a pick).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PickProblem {
    /// A picked id that is in neither store.
    Gone(String),
    /// Two picked entries (names) for one variable.
    Twice {
        first: String,
        second: String,
        variable: String,
    },
}

impl PickProblem {
    /// The refusal: for a create from the sheet, pick again; for a Retry
    /// (which keeps its request and has no picker), create it again.
    pub fn message(&self, retry: bool) -> String {
        let fix = if retry {
            "close this pane and create the sandbox again from Launch agent"
        } else {
            "open the picker and pick again"
        };
        match self {
            Self::Gone(id) if retry => format!(
                "Secrets & variables: a secret or variable this sandbox picked no longer exists (id {id}) — {fix}"
            ),
            Self::Gone(id) => format!(
                "Secrets & variables: a picked entry no longer exists (id {id}) — {fix}"
            ),
            Self::Twice {
                first,
                second,
                variable,
            } if retry => format!("Secrets & variables: {first} and {second} both set {variable} — {fix}"),
            Self::Twice {
                first,
                second,
                variable,
            } => format!("Secrets & variables: {first} and {second} both set {variable} — pick one"),
        }
    }
}

/// The first [`PickProblem`] of `picks`: a picked id in neither store, or
/// two picked entries for one variable. Exclusions of entries that no
/// longer exist change nothing and pass.
pub fn pick_problem(env: &[Entry], secrets: &[Entry], picks: &EntryPicks) -> Option<PickProblem> {
    let mut seen: Vec<&Entry> = Vec::new();
    for id in &picks.picked {
        let Some(e) = env.iter().chain(secrets).find(|e| &e.id == id) else {
            return Some(PickProblem::Gone(id.clone()));
        };
        if let Some(first) = seen
            .iter()
            .find(|s| s.variable == e.variable && s.id != e.id)
        {
            return Some(PickProblem::Twice {
                first: first.name.clone(),
                second: e.name.clone(),
                variable: e.variable.clone(),
            });
        }
        seen.push(e);
    }
    None
}

/// [`pick_problem`] for a create from the sheet, as its message.
pub fn check_picks(env: &[Entry], secrets: &[Entry], picks: &EntryPicks) -> Result<(), String> {
    match pick_problem(env, secrets, picks) {
        Some(p) => Err(p.message(false)),
        None => Ok(()),
    }
}

/// Tick (`on`) or untick entry `id` for a sandbox. Ticking unticks every
/// other entry for its variable (a default is excluded, a pick dropped);
/// unticking excludes a default and drops a pick. Unknown ids change nothing.
pub fn tick(env: &[Entry], secrets: &[Entry], picks: &mut EntryPicks, id: &str, on: bool) {
    let all = || env.iter().chain(secrets);
    let Some(entry) = all().find(|e| e.id == id) else {
        return;
    };
    let exclude = |picks: &mut EntryPicks, e: &Entry| {
        picks.picked.retain(|p| *p != e.id);
        if e.default && !picks.excluded.contains(&e.id) {
            picks.excluded.push(e.id.clone());
        }
    };
    if on {
        for other in all().filter(|e| e.id != id && e.variable == entry.variable) {
            exclude(picks, other);
        }
        picks.excluded.retain(|x| x != id);
        if !entry.default && !picks.picked.iter().any(|p| p == id) {
            picks.picked.push(id.to_string());
        }
    } else {
        exclude(picks, entry);
    }
}

/// The values a sandbox with `picks` gets: its defaults as
/// [`EnvLayers::app`], its picks as [`EnvLayers::sandbox`]. A Secret entry
/// whose value the secret store lacks is a `Conflict`.
pub fn layers(
    settings: &SettingsStore,
    store: &dyn SecretStore,
    picks: &EntryPicks,
) -> Result<EnvLayers, ApiError> {
    let s = settings.get();
    let eff = effective(&s.env.entries, &s.secrets.entries, picks);
    let value = |e: &Entry| -> Result<(String, String), ApiError> {
        if !s.secrets.entries.iter().any(|x| x.id == e.id) {
            return Ok((e.variable.clone(), e.value.clone().unwrap_or_default()));
        }
        match store.get(&secret_account(&e.id)) {
            Ok(Some(v)) if !v.is_empty() => Ok((e.variable.clone(), v)),
            Ok(_) => Err(conflict(format!(
                "{} has no value in the secret store — set it again on the Secrets page",
                e.name
            ))),
            Err(err) => Err(conflict(format!(
                "could not read {} from the secret store: {err}",
                e.name
            ))),
        }
    };
    Ok(EnvLayers {
        app: eff
            .defaults
            .into_iter()
            .map(value)
            .collect::<Result<_, _>>()?,
        sandbox: eff
            .picked
            .into_iter()
            .map(value)
            .collect::<Result<_, _>>()?,
        own: Vec::new(),
    })
}

// ── Loading ───────────────────────────────────────────────────────────────

/// Drop or fix entries a hand-edited or damaged `settings.json` holds
/// ([`crate::settings_store::Settings::sanitize`]): one message each.
/// Dropped: a bad id, name or variable, an id seen before (either store), a
/// name its store already has, an Environment value that is too long.
/// Fixed: a Secret entry's value (never kept in `settings.json`), a second
/// default for one variable (its default switched off).
pub fn sanitize(env: &mut Vec<Entry>, secrets: &mut Vec<Entry>) -> Vec<String> {
    let mut out = Vec::new();
    let mut ids: BTreeSet<String> = BTreeSet::new();
    let mut defaults: BTreeSet<String> = BTreeSet::new();
    for (section, list, secret) in [("env", env, false), ("secrets", secrets, true)] {
        let mut names: BTreeSet<String> = BTreeSet::new();
        list.retain_mut(|e| {
            let what = format!("{section}.entries");
            let problem = if !valid_id(&e.id) {
                Some(format!("'{}' has no valid id", e.name))
            } else if let Err(why) = check_entry_name(&e.name) {
                Some(why)
            } else if let Err(why) = check_entry_variable(&e.variable) {
                Some(why)
            } else if ids.contains(&e.id) {
                Some(format!("the id of {} is listed twice", e.name))
            } else if names.contains(&e.name) {
                Some(format!("{} is listed twice", e.name))
            } else if let Some(Err(why)) = (!secret)
                .then(|| e.value.as_deref().map(|v| check_value(&e.variable, v)))
                .flatten()
            {
                Some(why)
            } else {
                None
            };
            if let Some(why) = problem {
                out.push(format!("{what}: {why}; the entry is ignored"));
                return false;
            }
            ids.insert(e.id.clone());
            names.insert(e.name.clone());
            if secret && e.value.is_some() {
                out.push(format!(
                    "{what}: {} is secret, so its value is not kept in settings.json",
                    e.name
                ));
                e.value = None;
            }
            if e.default && !defaults.insert(e.variable.clone()) {
                out.push(format!(
                    "{what}: another default already sets {}; {} is no longer a default",
                    e.variable, e.name
                ));
                e.default = false;
            }
            true
        });
    }
    out
}

#[cfg(test)]
#[path = "entry_store_tests.rs"]
mod tests;
