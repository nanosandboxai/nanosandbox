//! The one-time move of earlier versions' variables into the Secrets and
//! Environment stores ([`crate::entry_store`]).
//!
//! **What moves.** An app-wide variable (`settings.json` `env.vars`) becomes
//! an entry named after it, default on: a plain one an Environment entry
//! with its value, a secret one (value under `env:<NAME>`) a Secret entry
//! whose value moves to `secret:<id>`. A sandbox's own variable (a version 1
//! `sandbox-env/<sandbox>.json` `vars`, a secret's value under
//! `sandbox:<sandbox>:<NAME>`) becomes an entry in the matching store,
//! default off, picked by that sandbox. Sandboxes whose own variable has the
//! same Variable and value share one entry, named after the variable when
//! it is the only one for it in its store; otherwise each is named
//! `<VARIABLE> (<sandbox>)` (its first sandbox). A name its store already
//! has gets a number (`FOO 2`). A sandbox keeps exactly the variables it
//! had: its defaults are the old app-wide ones and its picks its own ones,
//! and a pick wins over a default as its own variable won before.
//!
//! **A secret without a value** (the store does not have it) still becomes
//! an entry; it shows as missing ([`MigrateReport::missing`]). A variable
//! of a sandbox file that is not valid, and a file that can't be read, are
//! skipped (logged by name, never a value) and stay as they are.
//!
//! **Times.** A rewritten sandbox file's `applied_ms` is the time it was
//! started if the file has one, else its last change, else now; it stays
//! pending only if it was. An entry's `changed_ms` is the earliest
//! `applied_ms` of the sandboxes that use it (now when none has one), so no
//! sandbox shows "changed since start" because of the move.
//!
//! **Order of writes** (the design's): a journal
//! `$NANOSB_HOME/desktop/store.migrating` (ids and account names only:
//! the new entries' ids and values' accounts, the old accounts, each
//! file's new picks), then the Secret values, then `settings.json` (entries
//! added, `env.vars` removed; it stays version 1), then each sandbox file as
//! version 2, then the old accounts are deleted, the journal deleted, and
//! the marker `$NANOSB_HOME/desktop/store.migrated` written. A failure
//! before the old accounts are deleted puts everything back as it was (the
//! files rewritten so far, `settings.json`, the new values, the journal) and
//! is returned; the move runs again next launch. A failure to delete an old
//! account is logged and the move still completes (the value is already in
//! its entry). With the marker present nothing runs.
//!
//! **After a crash** (or an undo that could not finish) the journal is
//! still there, and the next run deals with it first: if `settings.json`
//! already has the new entries it rolls forward (every listed file made
//! version 2 with its picks, the old accounts deleted, the marker written);
//! if not, it removes the listed new values and starts afresh. Either way
//! no entry is duplicated and no value is left without an entry. The undo
//! after a returned failure goes backwards (files, `settings.json`, values,
//! journal) and stops at its first failure so the journal's state stays
//! one of those two.
//!
//! Entries are written directly, not through [`crate::entry_store::save`],
//! with its invariants: new ids unique across both stores, names unique in
//! their store, at most one default per variable (an app-wide variable for
//! which a default exists already becomes an entry with default off), and
//! a Secret value only in the secret store.

use std::collections::BTreeSet;
use std::path::Path;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::entry_store::{random_id, secret_account, Entry, StoreKind, ENTRY_NAME_MAX};
use crate::env_vars::{
    app_account, check_name, check_value, sandbox_account, SandboxEnvFile, SandboxEnvStore,
};
use crate::keys::SecretStore;
use crate::settings_store::{EnvEntry, Settings, SettingsStore};

/// The marker's file name under `$NANOSB_HOME/desktop/`.
pub const MARKER_FILE: &str = "store.migrated";
/// The journal's file name under `$NANOSB_HOME/desktop/` (a run in
/// progress, see [`Journal`]).
pub const JOURNAL_FILE: &str = "store.migrating";

/// What one run moved (all zero when the marker was already there).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MigrateReport {
    /// Environment entries created.
    pub env: usize,
    /// Secret entries created.
    pub secrets: usize,
    /// Sandbox files rewritten as version 2.
    pub sandboxes: usize,
    /// Secret entries created without a value (the store did not have it).
    pub missing: usize,
    /// Moved app-wide variables that are not defaults because an entry
    /// already there (added by hand) is the default for them, by variable.
    pub not_default: Vec<String>,
    /// Moved entries that got a number because an entry already there
    /// (added by hand) has their name.
    pub renamed: usize,
}

fn epoch_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
        .unwrap_or(0)
}

/// A variable as found, with its value (`None`: a secret the store lacks).
struct OldVar {
    kind: StoreKind,
    name: String,
    value: Option<String>,
    /// Its old secret-store account (secrets only).
    account: Option<String>,
}

/// A version 1 sandbox file.
struct OldFile {
    sandbox: String,
    /// The bytes as read: what a failed run writes back.
    raw: Vec<u8>,
    file: SandboxEnvFile,
    vars: Vec<OldVar>,
    applied_ms: u64,
}

/// A store value as the old app read it: empty counts as none.
fn stored(store: &dyn SecretStore, account: &str, name: &str) -> Result<Option<String>, String> {
    store
        .get(account)
        .map(|v| v.filter(|v| !v.is_empty()))
        .map_err(|e| format!("could not read {name} from the secret store: {e}"))
}

/// The app-wide variables with their values.
fn app_vars(vars: &[EnvEntry], store: &dyn SecretStore) -> Result<Vec<OldVar>, String> {
    vars.iter()
        .map(|v| {
            if v.secret {
                let account = app_account(&v.name);
                Ok(OldVar {
                    kind: StoreKind::Secret,
                    name: v.name.clone(),
                    value: stored(store, &account, &v.name)?,
                    account: Some(account),
                })
            } else {
                Ok(OldVar {
                    kind: StoreKind::Env,
                    name: v.name.clone(),
                    value: Some(v.value.clone().unwrap_or_default()),
                    account: None,
                })
            }
        })
        .collect()
}

/// Every version 1 sandbox file, and the `applied_ms` of the others.
fn old_files(
    sandboxes: &SandboxEnvStore,
    store: &dyn SecretStore,
    now: u64,
) -> Result<(Vec<OldFile>, Vec<u64>), String> {
    let mut out = Vec::new();
    let mut others = Vec::new();
    for sandbox in sandboxes.sandbox_names() {
        let skip = |why: String| {
            eprintln!("nanosb-desktop: the variables of sandbox {sandbox} were not moved: {why}");
        };
        let path = match sandboxes.path(&sandbox) {
            Ok(p) => p,
            Err(e) => {
                skip(e.message);
                continue;
            }
        };
        let raw = match std::fs::read(&path) {
            Ok(b) => b,
            Err(e) => {
                skip(format!("could not read {}: {e}", path.display()));
                continue;
            }
        };
        let json: Value = match serde_json::from_slice(&raw) {
            Ok(v) => v,
            Err(e) => {
                skip(format!("{} is not valid: {e}", path.display()));
                continue;
            }
        };
        let file = match sandboxes.load(&sandbox) {
            Ok(f) => f,
            Err(e) => {
                skip(e.message);
                continue;
            }
        };
        if json.get("version").and_then(Value::as_u64).unwrap_or(1) >= 2 {
            others.push(file.applied_ms);
            continue;
        }
        let mut vars = Vec::new();
        let items = json.get("vars").and_then(Value::as_array);
        for item in items.into_iter().flatten() {
            let Ok(v) = serde_json::from_value::<EnvEntry>(item.clone()) else {
                eprintln!("nanosb-desktop: sandbox {sandbox}: an item of vars is not a variable; it is skipped");
                continue;
            };
            if let Err(why) = check_name(&v.name) {
                eprintln!("nanosb-desktop: sandbox {sandbox}: {why}; the variable is skipped");
                continue;
            }
            if v.secret {
                let account = sandbox_account(&sandbox, &v.name);
                vars.push(OldVar {
                    kind: StoreKind::Secret,
                    value: stored(store, &account, &v.name)?,
                    name: v.name,
                    account: Some(account),
                });
            } else {
                let value = v.value.clone().unwrap_or_default();
                if let Err(why) = check_value(&v.name, &value) {
                    eprintln!("nanosb-desktop: sandbox {sandbox}: {why}; the variable is skipped");
                    continue;
                }
                vars.push(OldVar {
                    kind: StoreKind::Env,
                    name: v.name,
                    value: Some(value),
                    account: None,
                });
            }
        }
        let field = |k: &str| json.get(k).and_then(Value::as_u64).unwrap_or(0);
        let applied_ms = [field("applied_ms"), field("changed_ms"), now]
            .into_iter()
            .find(|t| *t > 0)
            .unwrap_or(now);
        out.push(OldFile {
            sandbox,
            raw,
            file,
            vars,
            applied_ms,
        });
    }
    Ok((out, others))
}

/// A name of at most [`ENTRY_NAME_MAX`] characters: `base`, cut to leave
/// room for `suffix`, then `suffix`.
fn fit(base: &str, suffix: &str) -> String {
    let room = ENTRY_NAME_MAX.saturating_sub(suffix.chars().count());
    let head: String = base.chars().take(room).collect();
    format!("{}{suffix}", head.trim_end())
}

/// `base`, or `base 2`, `base 3`, … : the first name `taken` lacks (added).
fn unique(taken: &mut BTreeSet<String>, base: &str) -> String {
    let base = fit(base, "");
    if taken.insert(base.clone()) {
        return base;
    }
    let mut n = 2u32;
    loop {
        let name = fit(&base, &format!(" {n}"));
        if taken.insert(name.clone()) {
            return name;
        }
        n += 1;
    }
}

/// The name of a sandbox entry for `variable` that `first` uses.
fn suffixed(variable: &str, first: &str) -> String {
    let room = ENTRY_NAME_MAX.saturating_sub(variable.chars().count() + 3);
    let sandbox: String = first.chars().take(room).collect();
    if sandbox.is_empty() {
        variable.to_string()
    } else {
        format!("{variable} ({sandbox})")
    }
}

/// A new id no entry has (`taken` holds every id, new ones added).
fn new_id(taken: &mut BTreeSet<String>) -> Result<String, String> {
    let id = random_id(&|id| taken.contains(id)).map_err(|e| e.message)?;
    taken.insert(id.clone());
    Ok(id)
}

/// What a run writes.
#[derive(Default)]
struct Plan {
    /// New entries with the Secret value to write (`None` for Environment
    /// entries and missing values).
    entries: Vec<(StoreKind, Entry, Option<String>)>,
    /// Each old file's picks (indexes into the files).
    picks: Vec<Vec<String>>,
    /// See [`MigrateReport::not_default`].
    not_default: Vec<String>,
    /// See [`MigrateReport::renamed`].
    renamed: usize,
}

/// Add `entry` (given a new id) to `out` with `value`: an Environment
/// entry's value goes into the entry, a Secret entry's beside it. Returns
/// the id.
fn push(
    out: &mut Vec<(StoreKind, Entry, Option<String>)>,
    ids: &mut BTreeSet<String>,
    kind: StoreKind,
    mut entry: Entry,
    value: Option<String>,
) -> Result<String, String> {
    entry.id = new_id(ids)?;
    let secret = match kind {
        StoreKind::Env => {
            entry.value = value;
            None
        }
        StoreKind::Secret => value,
    };
    let id = entry.id.clone();
    out.push((kind, entry, secret));
    Ok(id)
}

/// A sandbox-own value several sandboxes may share.
struct Group {
    kind: StoreKind,
    variable: String,
    value: Option<String>,
    files: Vec<usize>,
}

fn plan(
    cur: &Settings,
    app: &[OldVar],
    files: &[OldFile],
    other_applied: &[u64],
    now: u64,
) -> Result<Plan, String> {
    let mut ids: BTreeSet<String> = cur
        .env
        .entries
        .iter()
        .chain(&cur.secrets.entries)
        .map(|e| e.id.clone())
        .collect();
    // Names taken in each store: [Environment, Secrets].
    let mut names: [BTreeSet<String>; 2] = [
        cur.env.entries.iter().map(|e| e.name.clone()).collect(),
        cur.secrets.entries.iter().map(|e| e.name.clone()).collect(),
    ];
    let slot = |kind: StoreKind| match kind {
        StoreKind::Env => 0,
        StoreKind::Secret => 1,
    };
    // The names entries already there have: a moved one that gets a number
    // because of one of them is reported.
    let had = names.clone();
    let mut defaults: BTreeSet<String> = cur
        .env
        .entries
        .iter()
        .chain(&cur.secrets.entries)
        .filter(|e| e.default)
        .map(|e| e.variable.clone())
        .collect();
    let earliest = |times: &mut dyn Iterator<Item = u64>| times.filter(|t| *t > 0).min();
    let mut out = Plan {
        picks: vec![Vec::new(); files.len()],
        ..Plan::default()
    };
    // App-wide: every sandbox uses them.
    let all_applied = earliest(
        &mut files
            .iter()
            .map(|f| f.applied_ms)
            .chain(other_applied.iter().copied()),
    )
    .unwrap_or(now);
    for v in app {
        if had[slot(v.kind)].contains(&fit(&v.name, "")) {
            out.renamed += 1;
        }
        let name = unique(&mut names[slot(v.kind)], &v.name);
        let default = defaults.insert(v.name.clone());
        if !default {
            eprintln!(
                "nanosb-desktop: a default entry already sets {}; the moved app-wide {} is not a default",
                v.name, v.name
            );
            out.not_default.push(v.name.clone());
        }
        let entry = Entry {
            name,
            variable: v.name.clone(),
            default,
            changed_ms: all_applied,
            ..Entry::default()
        };
        push(&mut out.entries, &mut ids, v.kind, entry, v.value.clone())?;
    }

    // Sandbox-own: equal Variable and value share one entry.
    let mut groups: Vec<Group> = Vec::new();
    for (i, f) in files.iter().enumerate() {
        for v in &f.vars {
            let shared = v.value.is_some().then(|| {
                groups
                    .iter_mut()
                    .find(|g| g.kind == v.kind && g.variable == v.name && g.value == v.value)
            });
            match shared.flatten() {
                Some(g) => g.files.push(i),
                None => groups.push(Group {
                    kind: v.kind,
                    variable: v.name.clone(),
                    value: v.value.clone(),
                    files: vec![i],
                }),
            }
        }
    }
    for g in &groups {
        let alone = groups
            .iter()
            .filter(|o| o.kind == g.kind && o.variable == g.variable)
            .count()
            == 1;
        let taken = &mut names[slot(g.kind)];
        let base = if alone && !taken.contains(&g.variable) {
            g.variable.clone()
        } else {
            suffixed(&g.variable, &files[g.files[0]].sandbox)
        };
        if had[slot(g.kind)].contains(&fit(&base, "")) {
            out.renamed += 1;
        }
        let name = unique(taken, &base);
        let changed_ms = earliest(&mut g.files.iter().map(|i| files[*i].applied_ms)).unwrap_or(now);
        let entry = Entry {
            name,
            variable: g.variable.clone(),
            default: false,
            changed_ms,
            ..Entry::default()
        };
        let id = push(&mut out.entries, &mut ids, g.kind, entry, g.value.clone())?;
        for i in &g.files {
            out.picks[*i].push(id.clone());
        }
    }
    Ok(out)
}

/// What a run is about to write, saved before it writes anything (names
/// and ids only, never a value): a run that finds it after a crash
/// finishes or undoes that run first ([`resume`]).
#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(default)]
struct Journal {
    /// The new entries' ids.
    new_ids: Vec<String>,
    /// The new Secret values' accounts (`secret:<id>`).
    new_accounts: Vec<String>,
    /// The old accounts to delete once every file is version 2.
    old_accounts: Vec<String>,
    /// Each version 1 file's new picks and start time.
    files: Vec<JournalFile>,
    report: JournalReport,
}

#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(default)]
struct JournalFile {
    sandbox: String,
    picked: Vec<String>,
    applied_ms: u64,
}

#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(default)]
struct JournalReport {
    env: usize,
    secrets: usize,
    sandboxes: usize,
    missing: usize,
    not_default: Vec<String>,
    renamed: usize,
}

impl From<&JournalReport> for MigrateReport {
    fn from(r: &JournalReport) -> Self {
        Self {
            env: r.env,
            secrets: r.secrets,
            sandboxes: r.sandboxes,
            missing: r.missing,
            not_default: r.not_default.clone(),
            renamed: r.renamed,
        }
    }
}

/// Write `value` as `desktop/<name>` (atomic, mode 0600).
fn write_json(desktop: &Path, name: &str, value: &Value) -> Result<(), String> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    let path = desktop.join(name);
    let tmp = desktop.join(format!(".{name}.{}.tmp", std::process::id()));
    let result = (|| {
        std::fs::create_dir_all(desktop)?;
        let mut f = std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(&tmp)?;
        f.write_all(value.to_string().as_bytes())?;
        f.sync_all()?;
        std::fs::rename(&tmp, &path)?;
        std::fs::File::open(desktop)?.sync_all()
    })();
    if result.is_err() {
        std::fs::remove_file(&tmp).ok();
    }
    result.map_err(|e| format!("could not write {}: {e}", path.display()))
}

fn remove_journal(desktop: &Path) -> Result<(), String> {
    let path = desktop.join(JOURNAL_FILE);
    match std::fs::remove_file(&path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(format!("could not delete {}: {e}", path.display())),
    }
}

const NOTHING_CHANGED: &str = "Nothing was changed; the app tries again next launch";
const HALF_DONE: &str = "The move is half done; the app finishes or undoes it next launch";

/// The last steps: delete the old accounts (a failure is logged: the
/// values are in the entries), the journal, then write the marker.
fn complete(
    desktop: &Path,
    store: &dyn SecretStore,
    old_accounts: &[String],
    report: &MigrateReport,
) -> Result<(), String> {
    for account in old_accounts {
        if let Err(e) = store.remove(account) {
            eprintln!("nanosb-desktop: could not remove {account} from the secret store: {e}");
        }
    }
    let moved = "Your variables were moved; the app finishes next launch";
    remove_journal(desktop).map_err(|e| format!("{e}. {moved}"))?;
    let marker = serde_json::json!({
        "migrated_ms": epoch_ms(),
        "env": report.env,
        "secrets": report.secrets,
        "sandboxes": report.sandboxes,
        "missing": report.missing,
    });
    write_json(desktop, MARKER_FILE, &marker).map_err(|e| format!("{e}. {moved}"))
}

/// A run that stopped (crashed) left `journal`. When its `settings.json`
/// write happened (a new id is there, or it had no entries) it is finished:
/// every listed file still there is made version 2 with its picks (a file
/// deleted since, with its sandbox, is skipped), the old accounts
/// deleted, the marker written (`Ok(Some(report))`). Otherwise its new
/// values are removed and the journal deleted (`Ok(None)`): a fresh run
/// follows.
fn resume(
    desktop: &Path,
    journal: &Journal,
    settings: &SettingsStore,
    store: &dyn SecretStore,
    sandboxes: &SandboxEnvStore,
) -> Result<Option<MigrateReport>, String> {
    let s = settings.get();
    let settings_done = journal.new_ids.is_empty()
        || s.env
            .entries
            .iter()
            .chain(&s.secrets.entries)
            .any(|e| journal.new_ids.contains(&e.id));
    if !settings_done {
        for account in &journal.new_accounts {
            store.remove(account).map_err(|e| {
                format!("could not remove a value an earlier attempt saved: {e}. {NOTHING_CHANGED}")
            })?;
        }
        remove_journal(desktop).map_err(|e| format!("{e}. {NOTHING_CHANGED}"))?;
        return Ok(None);
    }
    for f in &journal.files {
        // Its sandbox was deleted since (and its file with it): there is
        // nothing to finish, and writing would make a file for no sandbox.
        if !sandboxes.has_file(&f.sandbox) {
            continue;
        }
        let mut next = sandboxes
            .load(&f.sandbox)
            .map_err(|e| format!("{}. {HALF_DONE}", e.message))?;
        if next.version < crate::env_vars::SANDBOX_ENV_VERSION {
            next.applied_ms = f.applied_ms;
        }
        for id in &f.picked {
            if !next.picks.picked.contains(id) {
                next.picks.picked.push(id.clone());
            }
        }
        sandboxes
            .write_v2(&f.sandbox, &next)
            .map_err(|e| format!("{}. {HALF_DONE}", e.message))?;
    }
    let report = MigrateReport::from(&journal.report);
    complete(desktop, store, &journal.old_accounts, &report)?;
    Ok(Some(report))
}

/// Move the old variables into the stores, once (see the module doc).
/// `Err` is a plain message (never a value) that says what state the data
/// is in: unchanged, half moved (finished or undone next launch), or moved.
pub fn migrate(
    home: &Path,
    settings: &SettingsStore,
    store: &dyn SecretStore,
    sandboxes: &SandboxEnvStore,
) -> Result<MigrateReport, String> {
    run(home, settings, store, sandboxes, usize::MAX)
}

/// [`migrate`], stopping (as a crash would) after step `stop_after` (1 =
/// values, 2 = `settings.json`, 3 = sandbox files) when it is below 4.
fn run(
    home: &Path,
    settings: &SettingsStore,
    store: &dyn SecretStore,
    sandboxes: &SandboxEnvStore,
    stop_after: usize,
) -> Result<MigrateReport, String> {
    let desktop = crate::persist::desktop_dir(home);
    if desktop.join(MARKER_FILE).exists() {
        return Ok(MigrateReport::default());
    }
    if let Ok(bytes) = std::fs::read(desktop.join(JOURNAL_FILE)) {
        // An unreadable journal says nothing; it is replaced below.
        if let Ok(journal) = serde_json::from_slice::<Journal>(&bytes) {
            if let Some(report) = resume(&desktop, &journal, settings, store, sandboxes)? {
                return Ok(report);
            }
        }
    }
    let unchanged = |why: String| format!("{why}. {NOTHING_CHANGED}");
    let now = epoch_ms();
    let start = settings.get();
    let old_vars = start.env.vars.clone();
    let app = app_vars(&old_vars, store).map_err(unchanged)?;
    let (files, other_applied) = old_files(sandboxes, store, now).map_err(unchanged)?;
    let plan = plan(&start, &app, &files, &other_applied, now).map_err(unchanged)?;
    let new_ids: BTreeSet<String> = plan.entries.iter().map(|(_, e, _)| e.id.clone()).collect();
    let mut report = MigrateReport {
        sandboxes: files.len(),
        not_default: plan.not_default.clone(),
        renamed: plan.renamed,
        ..MigrateReport::default()
    };
    for (kind, _, value) in &plan.entries {
        match kind {
            StoreKind::Env => report.env += 1,
            StoreKind::Secret => {
                report.secrets += 1;
                if value.is_none() {
                    report.missing += 1;
                }
            }
        }
    }
    let old_accounts: Vec<String> = app
        .iter()
        .chain(files.iter().flat_map(|f| &f.vars))
        .filter_map(|v| v.account.clone())
        .collect();

    // 0. The journal.
    let journal = Journal {
        new_ids: new_ids.iter().cloned().collect(),
        new_accounts: plan
            .entries
            .iter()
            .filter(|(_, _, v)| v.is_some())
            .map(|(_, e, _)| secret_account(&e.id))
            .collect(),
        old_accounts: old_accounts.clone(),
        files: files
            .iter()
            .zip(&plan.picks)
            .map(|(f, picked)| JournalFile {
                sandbox: f.sandbox.clone(),
                picked: picked.clone(),
                applied_ms: f.applied_ms,
            })
            .collect(),
        report: JournalReport {
            env: report.env,
            secrets: report.secrets,
            sandboxes: report.sandboxes,
            missing: report.missing,
            not_default: report.not_default.clone(),
            renamed: report.renamed,
        },
    };
    let journal_json = serde_json::to_value(&journal)
        .map_err(|e| unchanged(format!("could not serialize the migration journal: {e}")))?;
    write_json(&desktop, JOURNAL_FILE, &journal_json).map_err(unchanged)?;

    // What has been written so far, to put back after a failure. The undo
    // goes backwards and stops at its first failure, leaving the journal:
    // the next launch then finishes or undoes the rest consistently.
    let mut written: Vec<String> = Vec::new();
    let mut settings_written = false;
    let mut files_written: Vec<&OldFile> = Vec::new();
    let undo = |why: String,
                written: &[String],
                settings_written: bool,
                files_written: &[&OldFile]|
     -> String {
        let half = |e: String| format!("{why}; also could not put it back ({e}). {HALF_DONE}");
        for f in files_written {
            if let Err(e) = sandboxes.write_raw(&f.sandbox, &f.raw) {
                return half(e.message);
            }
        }
        if settings_written {
            let put_back = settings.update_with(|cur| {
                let keep = |list: &[Entry]| -> Vec<Entry> {
                    list.iter()
                        .filter(|e| !new_ids.contains(&e.id))
                        .cloned()
                        .collect()
                };
                Ok(serde_json::json!({
                    "env": { "vars": old_vars, "entries": keep(&cur.env.entries) },
                    "secrets": { "entries": keep(&cur.secrets.entries) },
                }))
            });
            if let Err(e) = put_back {
                return half(e.message);
            }
        }
        for account in written {
            if let Err(e) = store.remove(account) {
                return half(format!("could not remove a moved value: {e}"));
            }
        }
        if let Err(e) = remove_journal(&desktop) {
            return half(e);
        }
        unchanged(why)
    };

    // 1. The Secret values.
    for (_, e, value) in &plan.entries {
        let Some(value) = value else { continue };
        let account = secret_account(&e.id);
        if let Err(err) = store.set(&account, value) {
            return Err(undo(
                format!("could not save {} in the secret store: {err}", e.name),
                &written,
                false,
                &[],
            ));
        }
        written.push(account);
    }
    if stop_after <= 1 {
        return Ok(report);
    }

    // 2. settings.json: the entries added, env.vars removed.
    if !plan.entries.is_empty() || !old_vars.is_empty() {
        let saved = settings.update_with(|cur| {
            if cur.env.vars != old_vars {
                return Err(crate::error::ApiError::new(
                    crate::error::ApiErrorCode::Conflict,
                    "the app-wide variables changed while they were being moved",
                ));
            }
            let add = |kind: StoreKind, list: &[Entry]| -> Vec<Entry> {
                let mut list = list.to_vec();
                list.extend(
                    plan.entries
                        .iter()
                        .filter(|(k, _, _)| *k == kind)
                        .map(|(_, e, _)| e.clone()),
                );
                list
            };
            Ok(serde_json::json!({
                "env": { "vars": null, "entries": add(StoreKind::Env, &cur.env.entries) },
                "secrets": { "entries": add(StoreKind::Secret, &cur.secrets.entries) },
            }))
        });
        if let Err(e) = saved {
            return Err(undo(e.message, &written, false, &[]));
        }
        settings_written = true;
    }
    if stop_after <= 2 {
        return Ok(report);
    }

    // 3. Each sandbox file as version 2.
    for (f, picked) in files.iter().zip(&plan.picks) {
        let mut next = f.file.clone();
        for id in picked {
            if !next.picks.picked.contains(id) {
                next.picks.picked.push(id.clone());
            }
        }
        next.applied_ms = f.applied_ms;
        if let Err(e) = sandboxes.write_v2(&f.sandbox, &next) {
            return Err(undo(e.message, &written, settings_written, &files_written));
        }
        files_written.push(f);
    }
    if stop_after <= 3 {
        return Ok(report);
    }

    // 4. The old accounts, the journal, then the marker.
    complete(&desktop, store, &old_accounts, &report)?;
    Ok(report)
}

#[cfg(test)]
#[path = "entry_migrate_tests.rs"]
mod tests;
