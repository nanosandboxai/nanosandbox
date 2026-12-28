//! A sandbox project clone's git workflow, shared by the TUI and the desktop
//! app: `/sync` (auto-sync toggle, sync now, dry-run), `/apply`, `/discard`,
//! `/mounts`, and the commit poller that auto-syncs new agent commits.
//!
//! Agent commits are fetched to the source repo's `refs/nanosb/<id>` (never
//! the user's branch); `/apply` merges that ref into the user's current
//! branch. Every git command here is [`host_git`] (hardened against the
//! agent-writable clone config).

use nanosb_platform::limited::{self, Limits};
use std::path::{Path, PathBuf};

use sandbox::clone_git::Vm;
use sandbox::guest_end::{self, Guests};
use sandbox::{CloneTarget, ProjectMount};

use crate::gitcmd::{At, CloneGit, UserRepo};

/// What `/sync on` reports.
pub const AUTO_SYNC_ON: &str = "Auto-sync ENABLED for this panel.\n\
                                Agent commits are fetched to refs/nanosb/<id> in the source repo\n\
                                (never your branch). Review with /diff, then /apply. Use /sync off to disable.";

/// What `/sync off` reports.
pub const AUTO_SYNC_OFF: &str = "Auto-sync DISABLED for this panel.";

/// What `/apply` reports before anything was synced.
pub const NOTHING_TO_APPLY: &str = "Nothing to apply yet; run /sync first.";

/// The last line of `/mounts`.
pub const MOUNTS_NOTE: &str =
    "agent config/state mounts are set up by the deploy planner (read-only + per-sandbox state).";

/// `refs/nanosb/<id>` for a clone branch (`nanosb/<id>` or
/// `refs/heads/nanosb/<id>`).
pub fn review_ref(branch: &str) -> String {
    let short_id = branch
        .trim_start_matches("refs/heads/")
        .trim_start_matches("nanosb/");
    format!("refs/nanosb/{short_id}")
}

/// The first 7 characters of a commit id.
pub fn short_sha(sha: &str) -> &str {
    &sha[..7.min(sha.len())]
}

/// `/sync --dry-run`: what a sync would fetch (`None` = no project mount).
pub fn sync_dry_run(pm: Option<&ProjectMount>) -> String {
    pm.map(
        |pm| match (pm.worktree_base.as_ref(), pm.created_branches.first()) {
            (Some(wt), Some((_src, branch))) => format!(
                "dry-run: would fetch {} -> {} (clone {})",
                branch,
                review_ref(branch),
                wt.display()
            ),
            _ => "dry-run: nothing to sync (no clone/branch yet).".to_string(),
        },
    )
    .unwrap_or_else(|| "dry-run: no panel.".to_string())
}

/// `/sync`'s facts: `Git sync`, `Notify on commit` and `Branch` (the clone
/// branch, or `None` before the source branch exists).
pub fn sync_status_fields(
    auto: bool,
    notify_on_commit: bool,
    pm: Option<&ProjectMount>,
) -> (&'static str, &'static str, Option<String>) {
    (
        if auto { "ON (unsafe)" } else { "OFF (safe)" },
        if notify_on_commit { "ON" } else { "OFF" },
        pm.and_then(|pm| pm.created_branches.first())
            .map(|(_, b)| b.clone()),
    )
}

/// `/sync`: the auto-sync state, the notify setting and the clone branch.
pub fn sync_status(auto: bool, notify_on_commit: bool, pm: Option<&ProjectMount>) -> String {
    let (sync, notify, branch) = sync_status_fields(auto, notify_on_commit, pm);
    let branch_info = match branch {
        Some(b) => format!("Branch: {}", b),
        None => NO_SOURCE_BRANCH.to_string(),
    };
    format!(
        "Git sync: {}\nNotify on commit: {}\n{}",
        sync, notify, branch_info,
    )
}

/// What `/sync` says before the source branch exists.
pub const NO_SOURCE_BRANCH: &str = "No source branch created yet";

/// Create the source branch if setup deferred it (`/sync on`, `/sync now`).
pub fn ensure_source_branch(pm: &mut ProjectMount) -> Result<(), String> {
    if pm.created_branches.is_empty() {
        pm.create_source_branch_and_fetch()
            .map_err(|e| format!("Failed to create source branch: {}", e))?;
    }
    Ok(())
}

/// What `/sync now` fetches: every clone with its recorded branch, one per
/// sub-repo of a multi-repo project (empty before a branch is recorded).
pub fn sync_targets(pm: &ProjectMount) -> Vec<CloneTarget> {
    pm.clone_targets()
}

/// `/sync now` over `targets`, one fetch per clone. A single clone reports
/// as [`fetch_review`]; several report how many synced, then one line per
/// sub-repo ("2 of 3 synced." / "repo-c: Sync failed: its clone has no branch nanosb/x.").
/// `Err` when any fetch failed (the others are still synced).
pub fn sync_all(targets: &[CloneTarget]) -> Result<String, String> {
    if let [t] = targets {
        return fetch_review(&t.source, &t.clone, &t.branch);
    }
    let results: Vec<(String, Result<String, String>)> = targets
        .iter()
        .map(|t| {
            (
                t.label.clone(),
                fetch_review(&t.source, &t.clone, &t.branch),
            )
        })
        .collect();
    let synced = results.iter().filter(|(_, r)| r.is_ok()).count();
    let mut lines = vec![format!("{} of {} synced.", synced, results.len())];
    lines.extend(results.iter().map(|(label, r)| match r {
        Ok(m) | Err(m) => format!("{label}: {m}"),
    }));
    let text = lines.join("\n");
    if synced == results.len() {
        Ok(text)
    } else {
        Err(text)
    }
}

/// `/sync now`: fetch the clone's `branch` into the source repo's
/// `refs/nanosb/<id>` (no `--force` on the user's refs).
pub fn fetch_review(source: &Path, clone: &Path, branch: &str) -> Result<String, String> {
    let nanosb_ref = review_ref(branch);
    match sandbox::project::sync_clone(source, clone, branch) {
        Ok(notes) => {
            let mut said = format!("Synced to '{nanosb_ref}'.");
            notes.iter().for_each(|n| said.push_str(&format!(" {n}.")));
            Ok(said)
        }
        Err(e) => Err(format!("Sync failed: {e}.")),
    }
}

/// The label a sandbox's config carries for its project clone's branch.
pub const BRANCH_LABEL: &str = "nanosb.branch";

/// The `nanosb.branch` label in a sandbox's saved config text
/// (`config.json`, possibly followed by `deploy.json`), if any.
pub fn branch_label(config_text: &str) -> Option<String> {
    serde_json::Deserializer::from_str(config_text)
        .into_iter::<serde_json::Value>()
        .map_while(Result::ok)
        .find_map(|v| {
            v.get("labels")?
                .get(BRANCH_LABEL)?
                .as_str()
                .map(str::to_string)
        })
}

/// The branch of the leftover clone `clone`, from the saved configs of the
/// sandboxes that name it (`configs`: each sandbox's config text): their
/// `nanosb.branch` label, when exactly one branch is given. `None` when no
/// config names it or they disagree (the clone is then saved without one:
/// see [`sandbox::project::save_leftover_clone`]).
///
/// A config names the clone when one of its JSON string values is the
/// clone's path, a path inside it, or a `<host>:<guest>` mount of either
/// ([`names_path`]): `…/a1` never matches `…/a10`.
pub fn leftover_branch(configs: &[String], clone: &Path) -> Option<String> {
    let sought = Sought::of(clone);
    let mut found: Vec<String> = configs
        .iter()
        .filter(|text| config_names_path(text, &sought))
        .filter_map(|text| branch_label(text))
        .collect();
    found.sort();
    found.dedup();
    match found.as_slice() {
        [one] => Some(one.clone()),
        _ => None,
    }
}

/// A path that saved configs are searched for.
struct Sought {
    /// Its [`path_key`].
    key: String,
    /// The folder itself, if it is there: it has more names than one (a short
    /// name on Windows, a link above it).
    id: Option<nanosb_platform::fs::FileId>,
    /// The folder it is in, and its name there: a clone that is being removed is
    /// under another name for a moment, and none of its paths leads to it then.
    place: Option<(nanosb_platform::fs::FileId, String)>,
    windows: bool,
}

impl Sought {
    fn of(path: &Path) -> Self {
        Self {
            key: path_key(&path.to_string_lossy()),
            id: nanosb_platform::fs::path_file_id(path).ok(),
            place: Self::place_of(path, cfg!(windows), &nanosb_platform::fs::path_file_id),
            windows: cfg!(windows),
        }
    }

    fn place_of(
        path: &Path,
        windows: bool,
        id: &impl Fn(&Path) -> std::io::Result<nanosb_platform::fs::FileId>,
    ) -> Option<(nanosb_platform::fs::FileId, String)> {
        let name = path_key_on(&path.file_name()?.to_string_lossy(), windows);
        Some((id(path.parent()?).ok()?, name))
    }

    /// Whether the string `value` names it: by its text ([`names_path`]), or as a
    /// path to that folder or into it.
    fn named_by(&self, value: &str) -> bool {
        self.named_by_asking(value, nanosb_platform::fs::path_file_id)
    }

    fn named_by_asking(
        &self,
        value: &str,
        id: impl Fn(&Path) -> std::io::Result<nanosb_platform::fs::FileId>,
    ) -> bool {
        // Asking another computer for a folder can take a minute.
        let elsewhere = |key: &str| self.windows && key.starts_with("//");
        if elsewhere(&path_key_on(value, self.windows)) && !elsewhere(&self.key) {
            return false;
        }
        let same = |at: &Path| {
            (self.id.is_some() && id(at).ok() == self.id)
                || (self.place.as_ref()).is_some_and(|(_, name)| {
                    let its = at.file_name().unwrap_or_default().to_string_lossy();
                    path_key_on(&its, self.windows) == *name
                        && Self::place_of(at, self.windows, &id) == self.place
                })
        };
        names_path(value, &self.key, self.windows)
            || ((self.id.is_some() || self.place.is_some())
                && Path::new(value).is_absolute()
                && Path::new(value).ancestors().any(same))
    }
}

/// Whether a JSON string value of the config `text` (a stream: `config.json`
/// then `deploy.json`) names `sought`.
fn config_names_path(text: &str, sought: &Sought) -> bool {
    fn walk(v: &serde_json::Value, sought: &Sought) -> bool {
        match v {
            serde_json::Value::String(s) => {
                // `deploy.json` holds the config and the mounts as JSON in a
                // string, in which a path is escaped once more.
                let inner = || serde_json::from_str::<serde_json::Value>(s).ok();
                sought.named_by(s)
                    || (s.starts_with(['{', '[']) && inner().is_some_and(|v| walk(&v, sought)))
            }
            serde_json::Value::Array(a) => a.iter().any(|x| walk(x, sought)),
            serde_json::Value::Object(o) => o.values().any(|x| walk(x, sought)),
            _ => false,
        }
    }
    serde_json::Deserializer::from_str(text)
        .into_iter::<serde_json::Value>()
        .map_while(Result::ok)
        .any(|v| walk(&v, sought))
}

/// Whether the string `value` names the path keyed `needle`: the path
/// itself, a path inside it, a `<host>:<guest>` mount of either, or any of
/// these embedded in a longer value (`src=<path>,dst=…`, `--dir=<path>`).
///
/// Only at a path boundary: the character before the match must not
/// continue a path (`/`, `\`, a name character), and the one after must end
/// the name (`/` into the path, or a character that is not part of a
/// name), so `…/a1` never matches `…/a10`, `…/a1.bak` or `/x/…/a1`.
fn names_path(value: &str, needle: &str, windows: bool) -> bool {
    if needle.is_empty() {
        return false;
    }
    let name_char = |c: char| c.is_alphanumeric() || matches!(c, '.' | '_' | '-' | '~');
    let key = path_key_on(value, windows);
    key.match_indices(needle).any(|(at, _)| {
        let before = key[..at].chars().next_back();
        let after = key[at + needle.len()..].chars().next();
        let starts = before.is_none_or(|c| !(name_char(c) || matches!(c, '/' | '\\')));
        let ends = after.is_none_or(|c| c == '/' || !name_char(c));
        starts && ends
    })
}

/// Whether the saved config `text` of a sandbox (`config.json` then
/// `deploy.json`) names `path`. `None`: not all of it can be read.
pub fn config_names(text: &str, path: &Path) -> Option<bool> {
    let read = serde_json::Deserializer::from_str(text).into_iter::<serde_json::Value>();
    let whole = read.into_iter().all(|v| v.is_ok());
    let names = config_names_path(text, &Sought::of(path));
    (names || whole).then_some(names)
}

/// `path` as a comparison key: on Windows without a `\\?\` (or `\\?\UNC\`)
/// prefix, `\` as `/`, lowercase (NTFS names are case-insensitive); on
/// Unix as given. A trailing separator is dropped (never the root's).
fn path_key(path: &str) -> String {
    path_key_on(path, cfg!(windows))
}

fn path_key_on(path: &str, windows: bool) -> String {
    let key = if windows {
        // Anywhere in the value: a path can be embedded after a prefix.
        let plain = path.replace(r"\\?\UNC\", r"\\").replace(r"\\?\", "");
        plain.replace('\\', "/").to_lowercase()
    } else {
        path.to_string()
    };
    match key.strip_suffix('/') {
        Some(k) if !k.is_empty() && !k.ends_with(':') => k.to_string(),
        _ => key,
    }
}

/// Every sandbox's saved config text (`config.json` then `deploy.json`)
/// under `sandboxes_root`; an unreadable one is skipped (its clone is then
/// saved without a branch hint, never lost).
pub fn sandbox_config_texts(sandboxes_root: &Path) -> Vec<String> {
    let Ok(entries) = std::fs::read_dir(sandboxes_root) else {
        return Vec::new();
    };
    entries
        .flatten()
        .map(|e| {
            ["config.json", "deploy.json"]
                .iter()
                .filter_map(|f| std::fs::read_to_string(e.path().join(f)).ok())
                .collect::<String>()
        })
        .filter(|t| !t.is_empty())
        .collect()
}

/// Whether the sandbox in `dir` runs or is being started.
fn busy(dir: &Path) -> bool {
    crate::starting::under_way(dir)
        || !crate::supervisor::client::SupervisorClient::at(dir.to_path_buf())
            .wait_down(std::time::Duration::ZERO)
}

/// How a message about the sandbox in `dir` begins whose end was asked for and did not
/// come to its end, after its name: somebody may have started it again meanwhile.
pub fn ended_but(dir: &Path) -> &'static str {
    match busy(dir) {
        true => "was started again, so",
        false => "is stopped, but",
    }
}

/// The sandbox under `sandboxes_root` that still runs in `clone`, or is being
/// started, if any: its agent is writing there, or is going to. What one works in is
/// what its records say, or its start under way ([`works_in`]); one that runs, or is
/// being started, and does not say counts: nobody knows. A start writes that in a
/// moment, so it is waited for.
pub fn running_user_of(sandboxes_root: &Path, clone: &Path) -> Option<String> {
    running_user_unless(sandboxes_root, clone, &|| false)
}

/// [`running_user_of`] for one who may be `stopped` meanwhile: a start that has not
/// said what it works in is not waited for then, and counts.
pub fn running_user_unless(
    sandboxes_root: &Path,
    clone: &Path,
    stopped: &dyn Fn() -> bool,
) -> Option<String> {
    running_user_within(sandboxes_root, clone, RECORDS_WAIT, stopped)
}

/// [`running_user_of`], waiting up to `within`.
pub fn running_user_within(
    sandboxes_root: &Path,
    clone: &Path,
    within: std::time::Duration,
    stopped: &dyn Fn() -> bool,
) -> Option<String> {
    user_within(sandboxes_root, clone, None, within, stopped)
}

/// [`running_user_within`], another one than `me`.
fn user_within(
    sandboxes_root: &Path,
    clone: &Path,
    me: Option<&str>,
    within: std::time::Duration,
    stopped: &dyn Fn() -> bool,
) -> Option<String> {
    let sought = Sought::of(clone);
    let until = std::time::Instant::now() + within;
    let may = |dir: &Path| loop {
        match works_in(dir, &sought) {
            WorksIn::No => break false,
            WorksIn::Yes => break busy(dir),
            WorksIn::Unreadable | WorksIn::NotSaid => {
                let waits = std::time::Instant::now() < until && !stopped();
                if !waits || !crate::starting::under_way(dir) {
                    break busy(dir);
                }
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
        }
    };
    std::fs::read_dir(sandboxes_root)
        .ok()?
        .flatten()
        .filter(|e| me.is_none_or(|me| e.file_name() != me) && e.path().is_dir())
        .find(|e| may(&e.path()))
        .map(|e| e.file_name().to_string_lossy().into_owned())
}

/// Whether the records of the sandbox in `dir` say that it works in `clone`. One that runs
/// without records counts as a user of every clone, and the user is told why.
fn says_so(dir: &Path, clone: &Path) -> bool {
    matches!(works_in(dir, &Sought::of(clone)), WorksIn::Yes)
}

/// Why a clone is left alone that `user` ([`running_user_of`]) has.
pub fn why_busy(sandboxes_root: &Path, user: &str, clone: &Path) -> String {
    let dir = nanosb_protocol::dir_of(sandboxes_root, user);
    match crate::starting::under_way(&dir) {
        true if crate::starting::saving_last_run(&dir) => {
            format!("the last run of sandbox '{user}' is being saved")
        }
        true => format!("sandbox '{user}' is being started and may work in it"),
        false if says_so(&dir, clone) => format!("sandbox '{user}' runs in it"),
        false => {
            format!("sandbox '{user}' runs, and its records do not say whether it works in it")
        }
    }
}

/// Why `/discard` leaves a clone that `user` may write in.
fn not_reset(sandboxes_root: &Path, user: &str) -> String {
    let dir = nanosb_protocol::dir_of(sandboxes_root, user);
    match crate::starting::under_way(&dir) {
        true if crate::starting::saving_last_run(&dir) => {
            format!("The last run of '{user}' is being saved. Try again in a moment.")
        }
        true => format!(
            "'{user}' is being started and may work in this clone. Try again once it runs."
        ),
        false => format!(
            "'{user}' did not reset its clone. Resume it if it is paused, or stop it, and try again."
        ),
    }
}

/// How long [`other_user_of`] waits for a sandbox that is being made or started
/// and whose records are not all there yet: they are written before its image is
/// pulled.
pub const RECORDS_WAIT: std::time::Duration = std::time::Duration::from_secs(10);

/// The sandbox whose clone is being removed: as good as another one as soon as
/// somebody starts it again.
pub(crate) struct Ended {
    dir: PathBuf,
    /// The caller holds its start.
    claimed: bool,
    /// Its last run when its end began, by its `started_at`.
    last_run: Option<String>,
}

impl Ended {
    /// Once it is down, before anything of it is saved.
    pub(crate) fn new(dir: PathBuf, claimed: bool) -> Self {
        let last_run = Self::run(&dir);
        Self {
            dir,
            claimed,
            last_run,
        }
    }

    fn run(dir: &Path) -> Option<String> {
        let client = crate::supervisor::client::SupervisorClient::at(dir.to_path_buf());
        client.read_state().map(|s| s.started_at)
    }

    /// Why its clone has to stay: it runs, somebody else starts it, or it ran
    /// since or was removed, and what it wrote then may not be saved. One that is on its way out
    /// is waited for up to `within`.
    pub(crate) fn in_use(&self, within: std::time::Duration) -> Option<String> {
        use crate::supervisor::client::{Life, SupervisorClient};
        let name = self.dir.file_name().unwrap_or_default().to_string_lossy();
        let client = SupervisorClient::at(self.dir.clone());
        let until = std::time::Instant::now() + within;
        loop {
            let starts = !self.claimed && crate::starting::under_way(&self.dir);
            if !starts && client.wait_down(std::time::Duration::ZERO) {
                // Read last: a run that ended before the looks above counts too.
                let run = Self::run(&self.dir);
                return (run != self.last_run).then(|| match run {
                    Some(_) => format!("the sandbox '{name}' was started again meanwhile"),
                    // Nobody knows whether it ran before that.
                    None => format!("the sandbox '{name}' was removed meanwhile"),
                });
            }
            if client.life() == Life::Up || std::time::Instant::now() >= until {
                return Some(format!(
                    "the sandbox '{name}' runs, or is being started or stopped"
                ));
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
    }
}

/// Another sandbox for which a clone stays where it is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OtherUser {
    pub sandbox: String,
    /// Its records can't be read, so it only may work there.
    pub unreadable: bool,
}

impl OtherUser {
    /// Why the clone stays, for a message.
    pub fn why(&self) -> String {
        match self.unreadable {
            false => format!("the sandbox '{}' works in it too", self.sandbox),
            true => format!(
                "the record of the sandbox '{}' can't be read, so it may work in it too",
                self.sandbox
            ),
        }
    }
}

/// Another sandbox than `me` under `sandboxes_root` that works in `clone`,
/// running or not: its saved config names it (a fork, a restored snapshot), or
/// can't be read, or it is being made and will work there. `Err`: nobody knows, as
/// the sandboxes can't be listed, or one that is being made does not say in time
/// what it works in.
pub fn other_user_of(
    sandboxes_root: &Path,
    clone: &Path,
    me: Option<&str>,
) -> Result<Option<OtherUser>, String> {
    other_user_within(sandboxes_root, clone, me, RECORDS_WAIT)
}

pub(crate) fn other_user_within(
    sandboxes_root: &Path,
    clone: &Path,
    me: Option<&str>,
    within: std::time::Duration,
) -> Result<Option<OtherUser>, String> {
    let sought = Sought::of(clone);
    let unlisted = |e: std::io::Error| {
        format!(
            "the sandboxes in {} could not be listed, so it is not known whether another one works in the clone: {e}",
            sandboxes_root.display()
        )
    };
    let entries = match std::fs::read_dir(sandboxes_root) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        entries => entries.map_err(unlisted)?,
    };
    let until = std::time::Instant::now() + within;
    for entry in entries {
        let entry = entry.map_err(unlisted)?;
        if me.is_some_and(|me| entry.file_name() == me) || !entry.path().is_dir() {
            continue;
        }
        let sandbox = entry.file_name().to_string_lossy().into_owned();
        let unreadable = loop {
            let says = works_in(&entry.path(), &sought);
            // One that is being written is whole in a moment.
            let may_change = match says {
                WorksIn::Yes | WorksIn::No => false,
                WorksIn::Unreadable | WorksIn::NotSaid => busy(&entry.path()),
            };
            match says {
                WorksIn::Yes => break Some(false),
                _ if may_change && std::time::Instant::now() < until => {
                    std::thread::sleep(std::time::Duration::from_millis(50));
                }
                WorksIn::Unreadable => break Some(true),
                WorksIn::NotSaid if may_change => {
                    return Err(format!(
                        "'{sandbox}' is still being made and does not say yet whether it works in the clone too; try again in a moment"
                    ));
                }
                WorksIn::No | WorksIn::NotSaid => break None,
            }
        };
        if let Some(unreadable) = unreadable {
            return Ok(Some(OtherUser {
                sandbox,
                unreadable,
            }));
        }
    }
    Ok(None)
}

/// What a sandbox's saved records say of a clone.
enum WorksIn {
    Yes,
    No,
    /// One of them is there, and can't be read.
    Unreadable,
    /// One of them is not there (yet).
    NotSaid,
}

fn works_in(dir: &Path, sought: &Sought) -> WorksIn {
    // Also over the records of an earlier sandbox of that name.
    let named = crate::starting::clone_named(dir);
    if named.is_some_and(|named| config_names_path(&named, sought)) {
        return WorksIn::Yes;
    }
    let (mut unreadable, mut missing) = (false, None);
    for file in ["config.json", "deploy.json"] {
        match std::fs::read(dir.join(file)) {
            Ok(text) => {
                let text = String::from_utf8_lossy(&text);
                if config_names_path(&text, sought) {
                    return WorksIn::Yes;
                }
                unreadable |= serde_json::from_str::<serde_json::Value>(&text).is_err();
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => missing = missing.or(Some(file)),
            Err(_) => unreadable = true,
        }
    }
    match (unreadable, missing) {
        (true, _) => WorksIn::Unreadable,
        // `deploy.json` is written before the supervisor starts. One that runs
        // without it was started by its bare config (`nanosb supervise`).
        (false, Some("deploy.json")) if !crate::starting::under_way(dir) => WorksIn::No,
        // It may say which clone it is making.
        (false, Some(_)) => match crate::starting::clone_named(dir) {
            Some(named) if config_names_path(&named, sought) => WorksIn::Yes,
            Some(_) => WorksIn::No,
            None => WorksIn::NotSaid,
        },
        (false, None) => WorksIn::No,
    }
}

/// Every clone of every project, in both clones roots.
fn all_clones() -> Vec<PathBuf> {
    clones_under(&sandbox::project::clones_roots())
}

fn clones_under(roots: &[PathBuf]) -> Vec<PathBuf> {
    roots
        .iter()
        .filter_map(|root| std::fs::read_dir(root).ok())
        .flat_map(|projects| projects.flatten())
        .filter_map(|project| sandbox::project::clones_in(&project.path()).ok())
        .flatten()
        .collect()
}

/// Why nothing can be copied out of `clone` of another home now: a sandbox of this
/// home or of that one may be writing to it.
pub fn written_to(clone: &Path) -> Option<String> {
    use crate::supervisor::client::{Life, SupervisorClient};
    let homes = [
        Some(nanosb_platform::sys::nanosb_home()),
        sandbox::project::other_home(),
    ];
    homes.into_iter().flatten().find_map(|home| {
        let sandboxes = home.join("sandboxes");
        let mut user = running_user_of(&sandboxes, clone)?;
        // One that was stopped a moment ago is not told to be stopped.
        let client = SupervisorClient::at(nanosb_protocol::dir_of(&sandboxes, &user));
        if client.life() != Life::Up && client.wait_down(std::time::Duration::from_secs(10)) {
            user = running_user_of(&sandboxes, clone)?;
        }
        Some(format!(
            "the sandbox '{user}' of {} runs in its clone {}. Stop it first",
            home.display(),
            clone.display()
        ))
    })
}

/// The project clones that v0.3.0 left in the home that is only read
/// ([`sandbox::project::other_home`]), of `project` or of all, and how they are
/// handled there: lines for the user, `None` when there are none.
pub fn clones_elsewhere(project: Option<&Path>) -> Option<String> {
    let home = sandbox::project::other_home()?;
    let clones = match project {
        Some(project) => sandbox::project::clones_dirs(project)
            .split_off(1)
            .iter()
            .filter_map(|dir| sandbox::project::clones_in(dir).ok())
            .flatten()
            .collect(),
        None => clones_under(&[home.join("clones")]),
    };
    let how = match project {
        Some(_) => "cleanup",
        None => "gc",
    };
    let sandboxes = nanosb_platform::sys::nanosb_home().join("sandboxes");
    let mut lines = Vec::new();
    let mut rest = 0;
    for clone in &clones {
        let user = other_user_of(&sandboxes, clone, None).ok().flatten();
        let before = user.map(|user| {
            format!(
                " Not before the sandbox '{}' of this NANOSB_HOME is removed: it works in it.",
                user.sandbox
            )
        });
        // No gc or cleanup there takes one that a session goes on in.
        let sessions = sandbox::session::NamedIn::elsewhere(clone);
        let how = match sessions.iter().find(|session| session.resumes(clone)) {
            Some(session) => {
                let (command, folder) = session.resume_command();
                format!("a saved session names it: `env -u NANOSB_HOME {command}`, run in {folder}, and /destroy there save its work and remove both.")
            }
            None if before.is_some() => format!(
                "`{}` saves its work and removes it.",
                cleanup_command(&clone.to_string_lossy())
            ),
            None => {
                rest += 1;
                continue;
            }
        };
        let before = before.unwrap_or_default();
        lines.push(format!("  {}: {how}{before}", clone.display()));
    }
    if rest > 0 {
        lines.push(format!(
            "  {rest} that no session names: `env -u NANOSB_HOME nanosb {how}` saves their work and removes them."
        ));
    }
    (!clones.is_empty()).then(|| {
        format!(
            "Left {} project clone(s) in {}, which this NANOSB_HOME only reads:\n{}",
            clones.len(),
            home.display(),
            lines.join("\n")
        )
    })
}

/// Why `clone`, of this home, stays: a session goes on in it, or one is being copied
/// here and may be about to name it. Asked right before a clone is saved and removed:
/// whoever looked for the sessions may have done so before this one was saved. `named`:
/// the user named the clone, so a session that no resume takes does not count.
pub fn still_wanted(clone: &Path, named: bool) -> Option<String> {
    // In this order: what was being copied by the first look is saved by the second.
    let importing = sandbox::project::being_imported(clone);
    let by_session = || {
        let sessions = sandbox::session::NamedIn::all(clone);
        let wanted = |s: &&sandbox::session::NamedIn| !named || s.resumes(clone);
        let session = sessions.iter().find(wanted)?;
        Some(session.how_to_resume())
    };
    importing.or_else(by_session)
}

/// The clones the user chose to keep ([`sandbox::project::keep_clone`]).
pub fn kept_clones() -> Vec<PathBuf> {
    let mut all = clones_under(&[sandbox::project::clones_root()]);
    all.retain(|c| sandbox::project::is_kept_clone(c));
    all
}

/// The clones the saved config in `sandbox_dir` names.
pub fn clones_of(sandbox_dir: &Path) -> Vec<PathBuf> {
    let texts: Vec<String> = ["config.json", "deploy.json"]
        .iter()
        .filter_map(|f| std::fs::read_to_string(sandbox_dir.join(f)).ok())
        .collect();
    let mut all = all_clones();
    all.retain(|c| {
        let sought = Sought::of(c);
        texts.iter().any(|t| config_names_path(t, &sought))
    });
    all
}

/// Why the guest of the sandbox in `sandbox_dir` may not reset what it works in, for a
/// `/discard` of `clone`: that is another folder. The TUI of v0.3.0 made a clone and
/// mounted the project's own folder. Records that can't be read say nothing of the clone,
/// so it may be one. (On Windows it can be the sandbox's own disk, where nobody else has
/// files.)
fn works_elsewhere(sandbox_dir: &Path, clone: &Path) -> Option<&'static str> {
    if !sandbox_dir.exists() {
        return None;
    }
    let mut texts = Vec::new();
    for file in ["config.json", "deploy.json"] {
        let text = std::fs::read_to_string(sandbox_dir.join(file)).ok();
        // (Written to its end.)
        let whole = |text: &String| serde_json::from_str::<serde_json::Value>(text).is_ok();
        let Some(text) = text.filter(whole) else {
            return Some("may not work in this clone: its records can't be read");
        };
        texts.push(text);
    }
    let clone = Sought::of(clone);
    let named = texts.iter().any(|text| config_names_path(text, &clone));
    (!named && !crate::deploy::holds_work_here(sandbox_dir)).then_some(
        "does not work in this clone, but in a folder of its own, as an older nanosb started it",
    )
}

/// The clone of `project` that the sandbox in `sandbox_dir` works in, by its records,
/// for a program that did not make it: with the branches they name, or the clone's
/// own. `None` when there is no such one, or not all of that is certain.
pub fn clone_in_use(sandbox_dir: &Path, project: &Path) -> Option<ProjectMount> {
    let clones = clones_of(sandbox_dir);
    let [clone] = clones.as_slice() else {
        return None;
    };
    let real = |p: &Path| p.canonicalize().ok();
    let of = sandbox::project::leftover_clone_project(clone)?;
    if real(&of)? != real(project)? {
        return None;
    }
    mount_on(clone, project, label_in(sandbox_dir, clone))
}

/// The branch of `clone` by the config of the sandbox in `sandbox_dir`.
fn label_in(sandbox_dir: &Path, clone: &Path) -> Option<String> {
    let config = std::fs::read_to_string(sandbox_dir.join("config.json")).ok()?;
    leftover_branch(&[config], clone)
}

/// What git ignores in `mount`'s clone, so that only the clone has it: its paths
/// there. A repository that can't be read is named instead.
pub fn ignored_in(mount: &ProjectMount) -> Vec<String> {
    use sandbox::project::ProjectLayout;
    let Some(clone) = &mount.worktree_base else {
        return Vec::new();
    };
    let repos = match &mount.layout {
        ProjectLayout::MultiRepo { repos, .. } => {
            let name = |r: &sandbox::GitRepo| r.relative_path.clone();
            repos.iter().map(name).collect()
        }
        _ => vec![PathBuf::new()],
    };
    let of = |rel: PathBuf| {
        let at = clone.join(&rel);
        let ignored = CloneGit::open(&at).and_then(|git| git.ignored());
        let names = ignored.unwrap_or_else(|e| vec![format!("(not known: {e})")]);
        names
            .into_iter()
            .map(move |n| rel.join(n).to_string_lossy().into_owned())
    };
    repos.into_iter().flat_map(of).collect()
}

/// Where the project has all the commits of `clone`, which the sandbox in
/// `sandbox_dir` worked in: its `refs/nanosb/` names. Empty if a repository of it has
/// commits that are only in the clone.
pub fn saved_as(sandbox_dir: &Path, clone: &Path) -> Vec<String> {
    let find = || -> Option<Vec<String>> {
        let project = sandbox::project::leftover_clone_project(clone)?;
        let mount = mount_on(clone, &project, label_in(sandbox_dir, clone))?;
        let several = mount.created_branches.len() > 1;
        let mut refs = Vec::new();
        for (repo, branch) in &mount.created_branches {
            let at = match several {
                true => clone.join(repo.file_name()?),
                false => clone.to_path_buf(),
            };
            let tip = CloneGit::open(&at).ok()?.branch_tip(branch)?;
            let saved = sandbox::project::branch_to_nanosb_ref(branch);
            let own = UserRepo::of(repo, Some(&at)).ok()?.open().ok()?;
            if own.refname_to_id(&saved).ok()? != tip {
                return None;
            }
            refs.push(saved);
        }
        refs.sort();
        refs.dedup();
        Some(refs)
    };
    find().unwrap_or_default()
}

/// `project` with its clone `clone`: on the branch `label`, or the one a clone of that
/// name gets by itself. `None` when a repository of it has neither.
fn mount_on(clone: &Path, project: &Path, label: Option<String>) -> Option<ProjectMount> {
    use sandbox::project::ProjectLayout;
    let auto = format!("nanosb/{}", clone.file_name()?.to_string_lossy());
    let mut mount = ProjectMount::detect(project).ok()?;
    let repos: Vec<(PathBuf, PathBuf)> = match &mount.layout {
        ProjectLayout::SingleRepo { repo_path, .. } => {
            vec![(repo_path.clone(), clone.to_path_buf())]
        }
        ProjectLayout::MultiRepo { repos, .. } => repos
            .iter()
            .map(|r| (r.absolute_path.clone(), clone.join(&r.relative_path)))
            .collect(),
        ProjectLayout::NoGit => return None,
    };
    let mut branches = Vec::new();
    for (repo, clone) in repos {
        let git = crate::gitcmd::CloneGit::open(&clone).ok()?;
        let mut names = label.iter().chain([&auto]);
        let branch = names.find(|b| git.branch_tip(b).is_some())?;
        branches.push((repo, branch.clone()));
    }
    mount.resume(clone, branches).ok()?;
    Some(mount)
}

pub use sandbox::project::cleanup_command;

/// What a clone that stays needs, for a message: how its work gets saved.
pub fn how_to_save(clone: &str) -> String {
    format!(
        "`{}`, run in the project folder, saves it and removes the clone (with `--no-limits` also if it is very large)",
        cleanup_command(clone)
    )
}

/// `path`, given by the user, as a clone and the clones directory it is in.
/// `Err` when it is none: anything else must never be saved and deleted.
pub fn one_clone(path: &Path) -> Result<(PathBuf, PathBuf), String> {
    let real = |p: &Path| p.canonicalize().ok();
    // Asked for by name: one that a removal left aside gets its name back. (One
    // that still looks at it finds that, and leaves the clone.)
    let roots = sandbox::project::clones_roots();
    let above = path.parent().and_then(&real);
    let in_clones = above.is_some_and(|above| {
        let mut roots = roots.iter().filter_map(|r| real(r));
        roots.any(|root| above.parent() == Some(&root))
    });
    if in_clones && !path.exists() {
        sandbox::project::restore_clone(path)?;
    }
    let given = real(path).ok_or_else(|| format!("{} does not exist", path.display()))?;
    if let Some(why) = sandbox::project::in_other_home(&given) {
        return Err(why);
    }
    all_clones()
        .into_iter()
        .find(|c| real(c).as_ref() == Some(&given))
        .and_then(|c| Some((c.parent()?.to_path_buf(), c)))
        .ok_or_else(|| format!("{} is not a project clone of nanosandbox", path.display()))
}

/// The project [`project_for`] found.
#[derive(Debug, PartialEq, Eq)]
pub struct CloneProject {
    pub path: PathBuf,
    /// Where it was when the clone was made, if it was moved since.
    pub former: Option<PathBuf>,
}

/// The project to save `clone` in: its own, wherever the user is (`here`),
/// and no other they name (`given`). When its own is not there any more, the
/// one they name or are in, if that has the history the clone was made from.
pub fn project_for(
    clone: &Path,
    given: Option<&Path>,
    here: &Path,
) -> Result<CloneProject, String> {
    let own = sandbox::project::leftover_clone_project(clone);
    let real = |p: &Path| p.canonicalize().ok();
    if let Some(own) = own.as_ref().and_then(|p| real(p)) {
        if given.is_some_and(|g| real(g).as_ref() != Some(&own)) {
            return Err(format!(
                "{} is a clone of {}, not of that project",
                clone.display(),
                own.display()
            ));
        }
        return Ok(CloneProject {
            path: own,
            former: None,
        });
    }
    let path = given.unwrap_or(here);
    let project = ProjectMount::detect(path)?;
    if !sandbox::project::shares_history(&project, clone) {
        let of = own.as_ref().map_or_else(
            || "The project of this clone is not known".to_string(),
            |p| format!("The project of this clone was {}", p.display()),
        );
        return Err(format!(
            "{of}, and {} has none of the history it was made from. Name the project's folder with --project",
            path.display()
        ));
    }
    Ok(CloneProject {
        path: path.to_path_buf(),
        former: own,
    })
}

/// What `/apply` merges: `(source repo, refs/nanosb/<id>)`. `Err` says why
/// there is nothing.
pub fn apply_target(pm: &ProjectMount) -> Result<(UserRepo, String), String> {
    let (source, branch) = pm.created_branches.first().ok_or(NOTHING_TO_APPLY)?;
    let source = UserRepo::of(source, pm.worktree_base.as_deref())
        .map_err(|e| format!("Nothing to apply to: {e}."))?;
    Ok((source, review_ref(branch)))
}

/// `/apply [--force]`: merge `nanosb_ref` into the source repo's current
/// branch, fast-forward-only unless `force`.
///
/// The merge does not run the user's filters, so files in Git LFS arrive as
/// pointers: `git lfs checkout` then puts their contents there, as the user.
pub fn apply(source: &UserRepo, nanosb_ref: &str, force: bool) -> Result<String, String> {
    let before = At::Own(source)
        .git()
        .args(["rev-parse", "HEAD"])
        .output()
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .unwrap_or_default();
    let mut cmd = At::Own(source).git();
    if force {
        cmd.args(["merge", nanosb_ref]);
    } else {
        cmd.args(["merge", "--ff-only", nanosb_ref]);
    }
    match cmd.output() {
        Ok(o) if o.status.success() => Ok(format!(
            "Applied {} into your branch (fast-forward).{}",
            nanosb_ref,
            lfs_contents(source, &before)
        )),
        Ok(o) => Err(format!(
            "Apply failed (non-fast-forward?): {}\nReview with /diff, then /apply --force or rebase manually.",
            String::from_utf8_lossy(&o.stderr).trim()
        )),
        Err(e) => Err(format!("Apply failed: {}", e)),
    }
}

/// Put the contents of the files in Git LFS that changed since `before` into the
/// user's folder. Returns what to add to a message: nothing, or what is left to
/// do.
fn lfs_contents(source: &UserRepo, before: &str) -> String {
    let changed = At::Own(source)
        .git()
        .args(["diff", "--name-only", "-z", "--no-renames", before, "HEAD"])
        .output();
    let Ok(changed) = changed else {
        return String::new();
    };
    let changed = String::from_utf8_lossy(&changed.stdout).into_owned();
    let pointers = || -> Vec<&str> {
        let all = changed.split('\0').filter(|p| !p.is_empty());
        all.filter(|p| sandbox::project::is_lfs_pointer(&source.path().join(p)))
            .collect()
    };
    let came = pointers();
    if came.is_empty() {
        return String::new();
    }
    let mut cmd = crate::gitcmd::as_the_user("git", source);
    cmd.args(["lfs", "checkout"]);
    // Where an app that was opened from the Dock does not look by itself.
    if let Some(path) = std::env::var_os("PATH") {
        let mut all: Vec<_> = std::env::split_paths(&path).collect();
        all.extend(["/opt/homebrew/bin", "/usr/local/bin"].map(std::path::PathBuf::from));
        if let Ok(path) = std::env::join_paths(all) {
            cmd.env("PATH", path);
        }
    }
    // More than a command line may hold: then all that are here. Its names are
    // patterns, so what would match others is taken as it is.
    if came.len() <= 500 {
        cmd.arg("--");
        cmd.args(came.iter().map(|p| {
            p.chars()
                .flat_map(|c| match c {
                    '*' | '?' | '[' | ']' | '\\' => vec!['\\', c],
                    c => vec![c],
                })
                .collect::<String>()
        }));
    }
    let limits = Limits {
        time: std::time::Duration::from_secs(1800),
        idle: std::time::Duration::from_secs(300),
        memory: u64::MAX,
        output: 1 << 20,
        cut_output: false,
    };
    // (It ends well also when it did nothing: the files tell.)
    let _ = limited::run(cmd, Vec::new(), limits);
    let left = pointers();
    if left.is_empty() {
        return String::new();
    }
    let more = match left.len() {
        n if n > 3 => format!(" and {} more", n - 3),
        _ => String::new(),
    };
    // It says where git-lfs fetches from: the sandbox's work may have changed it.
    let config = match changed.split('\0').any(|p| p == ".lfsconfig") {
        true => " This merge changed .lfsconfig, which says where git-lfs fetches from: look at it first.",
        false => "",
    };
    format!(
        " In your folder {}{more} still hold only a pointer (Git LFS).{config} Run `git lfs install` once, then `git lfs pull` there.",
        left[..left.len().min(3)].join(", ")
    )
}

/// The in-guest `git` arguments `/discard` prefers (the clone is mounted at
/// [`sandbox::deploy::GUEST_HOME`]): host git never touches agent-writable
/// state when the guest can do it.
pub fn discard_guest_args(base: &str) -> [&str; 5] {
    discard_guest_args_at(sandbox::deploy::GUEST_HOME, base)
}

/// [`discard_guest_args`] for a clone mounted at `workspace` (a sandbox
/// whose project has its own folder, e.g. `/home/developer/<project>`).
pub fn discard_guest_args_at<'a>(workspace: &'a str, base: &'a str) -> [&'a str; 5] {
    ["-C", workspace, "reset", "--hard", base]
}

/// What `/discard` reports after the in-guest reset.
pub fn discarded_in_guest(base: &str) -> String {
    format!(
        "Discarded agent changes (in-guest reset to {}).",
        short_sha(base)
    )
}

/// What the guest did of a `/discard`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Guest {
    Done,
    /// It was not asked: there is none, or it can't.
    NotAsked,
    /// It said no, or the reset was cut off: some files may be reset.
    Failed,
}

/// Who asked for a `/discard`, and may leave while it runs.
pub struct Asker<'a> {
    /// They leave: nothing is begun any more. What was begun is brought to its end.
    pub leaves: &'a dyn Fn() -> bool,
    /// They stop the sandbox then, too: for how long that is waited for, as the host can
    /// finish what its guest did not. (Asked again meanwhile.)
    pub down_within: &'a dyn Fn() -> std::time::Duration,
    /// The host begins with its reset, which should not be cut short.
    pub host_begins: &'a dyn Fn(),
}

/// `/discard`: reset the clone of `sandbox` to `base`. In the guest when `guest_reset`
/// says that it did it there, as host git never touches
/// agent-writable state then; else by the host, and only while `sandbox` is down (one that
/// is paused, or being started, is not): its agent could change a folder of the clone into
/// a link while the host writes there.
///
/// Refused in both ways while another sandbox (a fork) runs or starts in the clone, whose
/// work would be lost too. A start that begins later waits for the end
/// ([`sandbox::project::Resetting`]).
pub fn discard(
    clone: &Path,
    base: &str,
    sandbox: Option<&str>,
    asker: &Asker,
    guest_reset: impl FnOnce() -> Guest,
) -> Result<String, String> {
    let root = crate::supervisor::sandboxes_root();
    discard_in(&root, clone, base, sandbox, asker, guest_reset)
}

fn discard_in(
    root: &Path,
    clone: &Path,
    base: &str,
    sandbox: Option<&str>,
    asker: &Asker,
    guest_reset: impl FnOnce() -> Guest,
) -> Result<String, String> {
    let stopped = asker.leaves;
    let given_up = || "Discard was given up: nothing was changed.".to_string();
    // Before the question: a start that it does not find looks at this later.
    let _reset = sandbox::project::Resetting::unless(clone, stopped)
        .map_err(|e| format!("Discard refused: {e}."))?
        .ok_or_else(given_up)?;
    let other = user_within(root, clone, sandbox, RECORDS_WAIT, stopped);
    if stopped() {
        return Err(given_up());
    }
    if let Some(other) = other {
        let dir = nanosb_protocol::dir_of(root, &other);
        return Err(match crate::starting::under_way(&dir) {
            true => not_reset(root, &other),
            false if says_so(&dir, clone) => format!(
                "'{other}' runs in the same clone, and its work would be lost too. Stop it, and try again."
            ),
            false => format!(
                "'{other}' runs, and its records do not say what it works in. If that is this clone, its work would be lost too. Stop it, and try again."
            ),
        });
    }
    let elsewhere = sandbox.and_then(|own| {
        let dir = nanosb_protocol::dir_of(root, own);
        let why = works_elsewhere(&dir, clone)?;
        Some((busy(&dir), format!(
            "Discard refused: '{own}' {why}. Nothing was changed. Undo there what you don't want, or stop the sandbox and /discard again: that resets the clone."
        )))
    });
    let works_there = elsewhere.is_some();
    let guest = match elsewhere {
        Some((true, why)) => {
            // (One that only starts has not all of its records yet.)
            let own = sandbox.unwrap_or_default();
            let starts = crate::starting::under_way(&nanosb_protocol::dir_of(root, own));
            return Err(if starts { not_reset(root, own) } else { why });
        }
        // Not even while it is stopped: it may be started again by now.
        Some((false, _)) => Guest::NotAsked,
        None => guest_reset(),
    };
    match guest {
        Guest::Done => return Ok(discarded_in_guest(base)),
        Guest::NotAsked if stopped() => return Err(given_up()),
        Guest::NotAsked | Guest::Failed => {}
    }
    if let Some(own) = sandbox {
        let runs = || busy(&nanosb_protocol::dir_of(root, own));
        let since = std::time::Instant::now();
        while runs() {
            if !stopped() || since.elapsed() >= (asker.down_within)() {
                return Err(match guest {
                    Guest::Failed => format!(
                        "The guest of '{own}' did not finish the reset: its clone may be reset in part. Try again; if that fails too, stop the sandbox first."
                    ),
                    _ => not_reset(root, own),
                });
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
    }
    (asker.host_begins)();
    let refused = |e: String| {
        match guest {
        Guest::Failed => format!(
            "Discard refused: {e}. Its guest had begun with the reset: the clone may be reset in part."
        ),
        _ => format!("Discard refused: {e}. Nothing was changed."),
    }
    };
    let git = CloneGit::open(clone).map_err(refused)?;
    let own = sandbox.filter(|_| !works_there);
    let own = own.map(|own| guest_end::guest_of(&nanosb_protocol::dir_of(root, own)));
    let guests = guest_end::guests_of(root, clone).max(own.unwrap_or(Guests::Unknown));
    // (Who runs in it was refused above. One that came since: no lock of its goes, and
    // the reset is brought to its end all the same.)
    let vm = match guests {
        Guests::Run => Vm::Down(None),
        ended => Vm::from(ended),
    };
    // Before any file is changed: it would end halfway.
    git.is_free(vm).map_err(refused)?;
    git.unsettle().map_err(refused)?;
    let out = At::Clone(&git)
        .git()
        .args(["reset", "--hard", base])
        .output()
        .map_err(|e| format!("Discard failed: {e}"))?;
    if !out.status.success() {
        return Err(format!(
            "Discard failed: {}",
            String::from_utf8_lossy(&out.stderr)
        ));
    }
    git.fit_work_tree()
        .and_then(|()| git.write_back(vm))
        .map_err(|e| format!("Discard failed: {e}"))?;
    Ok(format!(
        "Discarded agent changes; clone reset to {}.",
        short_sha(base)
    ))
}

/// One `/mounts` row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MountRow {
    /// `RW` or `RO`.
    pub mode: &'static str,
    pub host: PathBuf,
    pub guest: String,
}

/// `/mounts`: the project clone's mount and its source repos.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Mounts {
    pub rows: Vec<MountRow>,
    pub sources: Vec<PathBuf>,
}

/// The mounts of a sandbox with project mount `pm` (mounted at the guest home).
pub fn mounts(pm: Option<&ProjectMount>) -> Mounts {
    mounts_at(pm, sandbox::deploy::GUEST_HOME)
}

/// [`mounts`] for a clone mounted at `guest`.
pub fn mounts_at(pm: Option<&ProjectMount>, guest: &str) -> Mounts {
    let rows = pm
        .and_then(|pm| pm.worktree_base.clone())
        .map(|wt| MountRow {
            mode: "RW",
            host: wt,
            guest: guest.to_string(),
        })
        .into_iter()
        .collect();
    let sources = pm
        .map(|pm| {
            pm.created_branches
                .iter()
                .map(|(src, _)| src.clone())
                .collect()
        })
        .unwrap_or_default();
    Mounts { rows, sources }
}

/// `/mounts` as the TUI prints it.
pub fn mount_lines(m: &Mounts) -> Vec<String> {
    let mut lines = vec!["Mounts for this panel:".to_string()];
    if m.rows.is_empty() {
        lines.push("  (no project mount; sandbox has its own rootfs only)".to_string());
    }
    for r in &m.rows {
        lines.push(format!(
            "  {}  {}  ->  {}",
            r.mode,
            r.host.display(),
            r.guest
        ));
    }
    for src in &m.sources {
        lines.push(format!("  source repo: {}", src.display()));
    }
    lines.push(format!("  {MOUNTS_NOTE}"));
    lines
}

/// Snapshot of the per-panel data needed to detect and sync new commits.
/// Built on the async side and consumed by [`compute_project_commits`] on
/// a blocking thread, so git subprocesses never run on the event loop.
pub struct CommitSyncInput {
    /// Clone worktree path (None when the panel has no project mount).
    pub worktree: Option<std::path::PathBuf>,
    /// (source repo, branch) pairs created for this panel's clone.
    pub created_branches: Vec<(std::path::PathBuf, String)>,
    /// Last known HEAD SHA in the clone.
    pub last_known_head: Option<String>,
    /// Per-panel sync override (None = use global setting).
    pub sync_override: Option<bool>,
}

/// Result of a commit-sync pass, applied back to the app on the async side.
pub struct CommitSyncResult {
    /// (panel_idx, message) pairs for system notifications.
    pub notifications: Vec<(usize, String)>,
    /// (panel_idx, new_head) pairs to record as `last_known_head`.
    pub updated_heads: Vec<(usize, String)>,
    /// (panel_idx, new_base) pairs to record as `base_commit` (first poll).
    pub updated_bases: Vec<(usize, String)>,
}

/// Detect new commits in each panel's clone and sync them to source repos,
/// without touching `App`. Returns the notifications plus the per-panel
/// head/base updates that the async side must apply.
pub fn compute_project_commits(
    panels: &[CommitSyncInput],
    global_auto_sync: bool,
    notify_on_commit: bool,
) -> CommitSyncResult {
    let mut result = CommitSyncResult {
        notifications: Vec::new(),
        updated_heads: Vec::new(),
        updated_bases: Vec::new(),
    };
    for (panel_idx, panel) in panels.iter().enumerate() {
        let wt_base = match panel.worktree.as_ref() {
            Some(wt) => wt,
            None => continue,
        };
        let Ok(git) = CloneGit::look(wt_base) else {
            continue;
        };
        let Some(current_head) = git.head_id().map(|id| id.to_string()) else {
            continue;
        };
        if panel.last_known_head.is_none() {
            result.updated_bases.push((panel_idx, current_head.clone()));
            result.updated_heads.push((panel_idx, current_head));
            continue;
        }
        if panel.last_known_head.as_deref() == Some(&current_head) {
            continue;
        }
        let auto_sync = panel.sync_override.unwrap_or(global_auto_sync);
        let subject = At::Clone(&git)
            .git()
            .args(["log", "--format=%s", "-1"])
            .output()
            .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
            .unwrap_or_default();
        let short_sha = &current_head[..7.min(current_head.len())];
        if auto_sync {
            let (source_path, branch_name) = match panel.created_branches.first() {
                Some((src, branch)) => (src.clone(), branch.clone()),
                None => {
                    if notify_on_commit {
                        result.notifications.push((
                            panel_idx,
                            format!(
                                "New commit {}: {} (use /gitsync now to sync)",
                                short_sha, subject
                            ),
                        ));
                    }
                    result.updated_heads.push((panel_idx, current_head));
                    continue;
                }
            };
            let short_id = branch_name
                .trim_start_matches("refs/heads/")
                .trim_start_matches("nanosb/");
            let nanosb_ref = format!("refs/nanosb/{}", short_id);
            // Saving may take its time, and others look at the clone too.
            drop(git);
            let fetch_ok = fetch_review(&source_path, wt_base, &branch_name).is_ok();
            if fetch_ok {
                result.notifications.push((
                    panel_idx,
                    format!("Synced {} to {}: {}", short_sha, nanosb_ref, subject),
                ));
            }
        } else if notify_on_commit {
            result.notifications.push((
                panel_idx,
                format!(
                    "New commit {}: {} (use /gitsync now to sync)",
                    short_sha, subject
                ),
            ));
        }
        result.updated_heads.push((panel_idx, current_head));
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    /// One folder has several names (Windows: `RUNNER~1` for `runneradmin`, `\\\\?\\`;
    /// macOS: `/var` for `/private/var`; any link), and a config may have another
    /// one than the clone's record. The same folder counts, not the same text.
    #[test]
    fn a_clone_is_found_by_any_name_of_its_folder() {
        let tmp = tempfile::tempdir().unwrap();
        let real = tmp.path().join("a long name");
        let (clone, other) = (real.join("clones/a1"), real.join("clones/a2"));
        std::fs::create_dir_all(clone.join("sub")).unwrap();
        std::fs::create_dir_all(&other).unwrap();
        #[cfg(unix)]
        let named = {
            std::os::unix::fs::symlink(&real, tmp.path().join("short")).unwrap();
            tmp.path().join("short/clones/a1")
        };
        // (Its short name too where the temp folder has one, as on GitHub.)
        #[cfg(windows)]
        let named = clone.canonicalize().unwrap();
        let text = |at: &Path| {
            let mounts = serde_json::json!([{ "host_path": at }]).to_string();
            serde_json::json!({ "extra_mounts_json": mounts }).to_string()
        };
        for at in [&named, &named.join("sub")] {
            assert_eq!(config_names(&text(at), &clone), Some(true), "{at:?}");
            assert_eq!(config_names(&text(at), &other), Some(false), "{at:?}");
        }
        assert_eq!(config_names(&text(&clone), &named), Some(true));
        // The folder it is in is not it.
        assert_eq!(config_names(&text(&real), &clone), Some(false));
        // Gone, or moved aside: its place is left to go by.
        std::fs::remove_dir_all(&clone).unwrap();
        for at in [&clone, &named, &named.join("sub")] {
            assert_eq!(config_names(&text(at), &clone), Some(true), "{at:?}");
            assert_eq!(config_names(&text(at), &other), Some(false), "{at:?}");
        }
    }

    /// A path on another computer in some sandbox's config is not opened, which can
    /// take a minute, unless the clone is on one itself.
    #[test]
    fn no_other_computer_is_asked_for_a_clone_that_is_here() {
        let tmp = tempfile::tempdir().unwrap();
        let here = tmp.path().to_string_lossy().into_owned();
        let id = nanosb_platform::fs::path_file_id(tmp.path()).ok();
        let asks = |clone: &str, value: &str| {
            let sought = Sought {
                key: path_key_on(clone, true),
                id,
                place: None,
                windows: true,
            };
            let asked = std::cell::Cell::new(false);
            sought.named_by_asking(value, |_| {
                asked.set(true);
                Err(std::io::ErrorKind::NotFound.into())
            });
            asked.get()
        };
        // (Absolute on the system that runs the test too.)
        for share in [
            "//server/share/x",
            r"\\server\share\x",
            r"\\?\UNC\server\share",
        ] {
            assert!(!asks(r"C:\clones\a1", share), "{share}");
        }
        assert!(asks("//server/share/clones/a1", "//server/share/x"));
        assert!(asks(r"C:\clones\a1", &here));
    }

    /// One that runs without a `deploy.json` (`nanosb supervise` of the cloud)
    /// works in no clone; one without any record is not known.
    #[test]
    fn a_running_sandbox_without_a_deploy_record_works_in_no_clone() {
        let tmp = tempfile::tempdir().unwrap();
        let (root, clone) = (tmp.path().join("sandboxes"), tmp.path().join("clones/a1"));
        let dir = root.join("cloud");
        std::fs::create_dir_all(&dir).unwrap();
        let state = serde_json::json!({
            "sandbox_name": "cloud", "state": "running", "pid": null, "exit_code": null,
            "started_at": "t", "config_hash": "h", "supervisor_pid": std::process::id(),
        });
        std::fs::write(dir.join("state.json"), state.to_string()).unwrap();
        let ask = || other_user_within(&root, &clone, Some("one"), std::time::Duration::ZERO);
        assert!(ask().unwrap_err().contains("'cloud'"));
        std::fs::write(dir.join("config.json"), "{}").unwrap();
        assert_eq!(ask(), Ok(None));
    }

    /// A start of another sandbox is no user of a clone that it does not name, however
    /// long it takes: `/discard` is not refused for it.
    #[test]
    fn only_a_start_that_may_work_in_the_clone_runs_there() {
        use std::time::Duration;
        let tmp = tempfile::tempdir().unwrap();
        let (root, clone) = (tmp.path().join("sandboxes"), tmp.path().join("clones/a1"));
        let dir = root.join("web");
        let claim = crate::starting::claim(&dir).unwrap();
        let ask = |ms| running_user_within(&root, &clone, Duration::from_millis(ms), &|| false);
        // One that says nothing yet may be any.
        assert_eq!(ask(100).as_deref(), Some("web"));
        assert!(not_reset(&root, "web").contains("is being started"));
        assert!(why_busy(&root, "web", &clone).contains("is being started"));
        // Nobody waits for it who was told to stop.
        let began = std::time::Instant::now();
        let user = running_user_unless(&root, &clone, &|| true);
        assert_eq!(user.as_deref(), Some("web"));
        assert!(began.elapsed() < RECORDS_WAIT);
        // It copies another project for minutes, and says where to.
        claim.works_in(&tmp.path().join("clones/b1"));
        assert_eq!(ask(0), None);
        claim.works_in(&clone);
        assert_eq!(ask(0).as_deref(), Some("web"));
        std::fs::remove_file(dir.join(crate::starting::CLONE_FILE)).unwrap();
        // Its records are waited for.
        let no = std::thread::scope(|s| {
            s.spawn(|| {
                std::thread::sleep(Duration::from_millis(200));
                for file in ["config.json", "deploy.json"] {
                    std::fs::write(dir.join(file), "{}").unwrap();
                }
            });
            ask(5_000)
        });
        assert_eq!(no, None);
        claim.saves_last_run();
        assert!(not_reset(&root, "web").contains("is being saved"));
        assert!(why_busy(&root, "web", &clone).contains("is being saved"));
        drop(claim);
        // (A process that another test is starting holds the lock until it has
        // become its own program.)
        let until = std::time::Instant::now() + Duration::from_secs(5);
        while crate::starting::under_way(&dir) && std::time::Instant::now() < until {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(not_reset(&root, "web").contains("did not reset its clone"));
    }

    /// A sandbox that is being made (a fork whose records are being copied, any
    /// create) is waited for until it says what it works in; one that does not say
    /// is an error, not a user of the clone.
    #[test]
    fn a_sandbox_that_is_being_made_is_waited_for() {
        use std::time::Duration;
        let tmp = tempfile::tempdir().unwrap();
        let (root, clone) = (tmp.path().join("sandboxes"), tmp.path().join("clones/a1"));
        let dir = root.join("fork");
        let claim = crate::starting::claim(&dir).unwrap();
        let ask = |ms| other_user_within(&root, &clone, Some("one"), Duration::from_millis(ms));
        assert!(ask(100).unwrap_err().contains("'fork' is still being made"));
        // One that copies its project for minutes says at once where to.
        claim.works_in(&tmp.path().join("clones/a10"));
        assert_eq!(ask(0), Ok(None));
        // Also over the records of an earlier sandbox of that name.
        for file in ["config.json", "deploy.json"] {
            std::fs::write(dir.join(file), "{}").unwrap();
        }
        claim.works_in(&clone);
        let fork = OtherUser {
            sandbox: "fork".into(),
            unreadable: false,
        };
        assert_eq!(ask(0), Ok(Some(fork.clone())));
        for file in ["config.json", "deploy.json"] {
            std::fs::remove_file(dir.join(file)).unwrap();
        }
        // What another process left says nothing.
        let file = dir.join(crate::starting::CLONE_FILE);
        std::fs::write(&file, r#"{"pid":1,"stamp":1,"clone":"/x"}"#).unwrap();
        assert!(ask(0).is_err());
        std::fs::remove_file(&file).unwrap();
        let write = |to: &Path| {
            let mounts = serde_json::json!([{ "host_path": to }]).to_string();
            let deploy = serde_json::json!({ "extra_mounts_json": mounts });
            std::fs::write(dir.join("config.json"), "{}").unwrap();
            std::thread::sleep(Duration::from_millis(200));
            std::fs::write(dir.join("deploy.json"), deploy.to_string()).unwrap();
        };
        for (to, is) in [(clone.clone(), Some(fork)), (root.clone(), None)] {
            std::thread::scope(|s| {
                s.spawn(|| {
                    std::thread::sleep(Duration::from_millis(200));
                    write(&to);
                });
                assert_eq!(ask(10_000), Ok(is));
            });
            for file in ["config.json", "deploy.json"] {
                std::fs::remove_file(dir.join(file)).unwrap();
            }
        }
        // Nobody makes it, and it says nothing: a folder left over.
        drop(claim);
        std::fs::create_dir_all(dir.join("logs")).unwrap();
        assert!(crate::starting::tests::given_up(&dir));
        std::fs::write(dir.join("state.json"), r#"{"sandbox_name":"fork","state":"stopped","pid":null,"exit_code":0,"started_at":"t","config_hash":"h"}"#).unwrap();
        assert_eq!(ask(0), Ok(None));
        assert!(!dir.join(crate::starting::CLONE_FILE).exists());
        // Its record is damaged: it may work there.
        std::fs::write(dir.join("deploy.json"), "{").unwrap();
        let damaged = ask(0).unwrap().unwrap();
        assert!(damaged.unreadable && damaged.why().contains("'fork' can't be read"));
    }

    /// A sandbox's clone is named only in `deploy.json`, in the mounts, which are
    /// JSON in a JSON string: every backslash of a Windows path is there twice
    /// more. In each form Windows gives a path, and no other clone.
    #[test]
    fn a_clone_is_found_in_the_mounts_of_a_deploy_record() {
        let named = |path: &str, windows| Sought {
            key: path_key_on(path, windows),
            id: None,
            place: None,
            windows,
        };
        let deploy = |host: &str| {
            let mounts = serde_json::json!([
                {"tag": "agent", "host_path": "x", "target": "/agent"},
                {"tag": "nanosb-0", "host_path": host, "target": "/home/developer/app"},
            ]);
            let config = serde_json::json!({"name": "a", "project": {"path": r"C:\src\app"}});
            serde_json::json!({
                "config_json": config.to_string(), "extra_mounts_json": mounts.to_string(),
            })
            .to_string()
        };
        let clone = named(r"C:\nsb cli-ü\clones\f03b\1d6fef15", true);
        for host in [
            r"C:\nsb cli-ü\clones\f03b\1d6fef15",
            r"\\?\C:\nsb cli-ü\clones\f03b\1d6fef15",
            r"c:\NSB cli-ü\clones/f03b/1d6fef15",
        ] {
            assert!(config_names_path(&deploy(host), &clone), "{host}");
        }
        for host in [
            r"C:\nsb cli-ü\clones\f03b\1d6fef15-2",
            r"D:\nsb cli-ü\clones\f03b\1d6fef15",
        ] {
            assert!(!config_names_path(&deploy(host), &clone), "{host}");
        }
        let share = named(r"\\srv\clones\a1", true);
        let verbatim = deploy(r"\\?\UNC\srv\clones\a1");
        assert!(config_names_path(&verbatim, &share));
        // A name with a backslash or a quote in it, elsewhere.
        for host in ["/home/me/clones/a1", "/home/a\\b \"c\"/clones/a1"] {
            assert!(
                config_names_path(&deploy(host), &named(host, false)),
                "{host}"
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn the_cleanup_command_can_be_pasted() {
        for (path, shown) in [
            ("/a/b-1", "/a/b-1"),
            ("/My Files/b", "'/My Files/b'"),
            // PowerShell makes two of it.
            ("/a,b", "'/a,b'"),
            ("/it's/$b", r"'/it'\''s/$b'"),
        ] {
            let command = format!("nanosb cleanup --clone {shown}");
            assert_eq!(cleanup_command(path), command);
        }
    }

    #[test]
    fn a_leftover_clone_s_branch_comes_from_the_configs_naming_it() {
        let a = r#"{"labels":{"nanosb.branch":"feature/x"},"m":"/c/h/a1"}{"d":1}"#.to_string();
        let b = r#"{"labels":{"nanosb.branch":"feature/y"},"m":"/c/h/b1"}"#.to_string();
        let b2 = r#"{"labels":{"nanosb.branch":"feature/z"},"m":"/c/h/b1"}"#.to_string();
        assert_eq!(branch_label(&a).as_deref(), Some("feature/x"));
        assert_eq!(branch_label("{}"), None);
        let configs = vec![a, b.clone()];
        assert_eq!(
            leftover_branch(&configs, Path::new("/c/h/a1")).as_deref(),
            Some("feature/x")
        );
        assert_eq!(leftover_branch(&configs, Path::new("/c/h/none")), None);
        // Two sandboxes disagree: no hint.
        assert_eq!(leftover_branch(&[b, b2], Path::new("/c/h/b1")), None);
    }

    /// A clone is named by its exact path, a path inside it or a mount of
    /// either, in any JSON value; never by a longer sibling (`a1` vs `a10`).
    #[test]
    fn a_leftover_clone_is_named_only_at_a_path_boundary() {
        let cfg = |m: serde_json::Value, b: &str| {
            format!(
                "{}{}",
                serde_json::json!({"labels": {"nanosb.branch": b}, "mounts": m}),
                r#"{"deploy":1}"#
            )
        };
        let a10 = cfg(serde_json::json!(["/c/h/a10:/w"]), "feature/ten");
        assert_eq!(
            leftover_branch(std::slice::from_ref(&a10), Path::new("/c/h/a1")),
            None
        );
        assert_eq!(
            leftover_branch(&[a10], Path::new("/c/h/a10")).as_deref(),
            Some("feature/ten")
        );
        let object = cfg(serde_json::json!([{"host_path": "/c/h/a1/"}]), "feature/o");
        assert_eq!(
            leftover_branch(&[object], Path::new("/c/h/a1")).as_deref(),
            Some("feature/o")
        );
        let inside = cfg(serde_json::json!(["/c/h/a1/sub:/w/sub"]), "feature/i");
        assert_eq!(
            leftover_branch(&[inside], Path::new("/c/h/a1")).as_deref(),
            Some("feature/i")
        );
        // Embedded in a longer value, still only at a path boundary.
        for (value, named) in [
            ("src=/c/h/a1,dst=/w", true),
            ("--dir=/c/h/a1", true),
            ("--dir=/c/h/a1/sub --ro", true),
            ("x=/c/h/a10", false),
            ("x=/c/h/a1.bak", false),
            ("/x/c/h/a1", false),
            ("x/c/h/a1", false),
        ] {
            let text = cfg(serde_json::json!([value]), "feature/e");
            assert_eq!(
                leftover_branch(&[text], Path::new("/c/h/a1")).is_some(),
                named,
                "{value}"
            );
        }
        // Not a JSON value (a key, or the raw text outside a string): no.
        let key_only = r#"{"labels":{"nanosb.branch":"x"},"/c/h/a1":1}"#.to_string();
        assert_eq!(leftover_branch(&[key_only], Path::new("/c/h/a1")), None);
    }

    /// Windows: a saved config is JSON (backslashes doubled), and the same
    /// clone may be spelled with `/`, `\\?\` or another case.
    #[cfg(windows)]
    #[test]
    fn a_leftover_clone_is_found_by_any_windows_spelling() {
        let clone = Path::new(r"C:\Users\me\.nanosandbox\clones\h\a1");
        let cfg = |m: &str| {
            serde_json::json!({
                "labels": {"nanosb.branch": "feature/w"},
                "mounts": [format!("{m}:/w")],
            })
            .to_string()
        };
        let plain = cfg(r"C:\Users\me\.nanosandbox\clones\h\a1");
        assert!(plain.contains(r"C:\\Users"), "{plain}");
        for text in [
            plain,
            cfg("C:/Users/me/.nanosandbox/clones/h/a1"),
            cfg(r"\\?\C:\Users\me\.nanosandbox\clones\h\a1"),
            cfg(r"c:\users\ME\.nanosandbox\clones\h\a1"),
        ] {
            assert_eq!(
                leftover_branch(std::slice::from_ref(&text), clone).as_deref(),
                Some("feature/w"),
                "{text}"
            );
        }
        // The clone asked for in its `\\?\` form matches a plain config.
        let verbatim = Path::new(r"\\?\C:\Users\me\.nanosandbox\clones\h\a1");
        assert_eq!(
            leftover_branch(&[cfg(r"C:\Users\me\.nanosandbox\clones\h\a1")], verbatim).as_deref(),
            Some("feature/w")
        );
        // Embedded after a prefix, in any spelling.
        assert_eq!(
            leftover_branch(
                &[cfg(r"--dir=\\?\C:\Users\me\.nanosandbox\clones\h\a1 --ro")],
                clone
            )
            .as_deref(),
            Some("feature/w")
        );
        let unc = Path::new(r"\\?\UNC\srv\share\clones\a1");
        assert_eq!(
            leftover_branch(&[cfg(r"\\srv\share\clones\a1")], unc).as_deref(),
            Some("feature/w")
        );
        assert_eq!(
            leftover_branch(&[cfg(r"C:\Users\me\.nanosandbox\clones\h\a10")], clone),
            None
        );
    }
    use std::process::Command;

    fn git(dir: &Path, args: &[&str]) -> String {
        let out = Command::new("git")
            .args(args)
            .current_dir(dir)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_AUTHOR_NAME", "t")
            .env("GIT_AUTHOR_EMAIL", "t@t")
            .env("GIT_COMMITTER_NAME", "t")
            .env("GIT_COMMITTER_EMAIL", "t@t")
            .output()
            .unwrap();
        assert!(out.status.success(), "git {args:?}: {out:?}");
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    }

    /// A source repo and its clone, both under one temp dir (never the
    /// real `~/.nanosandbox/clones`).
    fn repo_with_clone() -> (tempfile::TempDir, ProjectMount, PathBuf) {
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("src");
        std::fs::create_dir(&src).unwrap();
        git(&src, &["init", "-q", "-b", "main"]);
        std::fs::write(src.join("README"), "hi").unwrap();
        git(&src, &["add", "README"]);
        git(&src, &["commit", "-q", "-m", "init"]);
        let mut pm = ProjectMount::detect(&src).unwrap();
        let clone = pm
            .setup_in(
                &tmp.path().join("clones"),
                "ops01",
                &sandbox::BranchStrategy::Auto,
            )
            .unwrap();
        (tmp, pm, clone)
    }

    fn commit(dir: &Path, file: &str) {
        std::fs::write(dir.join(file), file).unwrap();
        git(dir, &["add", file]);
        git(dir, &["commit", "-q", "-m", file]);
    }

    #[test]
    fn review_refs_drop_the_branch_prefix() {
        assert_eq!(review_ref("nanosb/abc"), "refs/nanosb/abc");
        assert_eq!(review_ref("refs/heads/nanosb/abc"), "refs/nanosb/abc");
        assert_eq!(short_sha("0123456789"), "0123456");
        assert_eq!(short_sha("01"), "01");
    }

    #[test]
    fn sync_texts_match_the_tui() {
        assert_eq!(sync_dry_run(None), "dry-run: no panel.");
        let (_tmp, pm, clone) = repo_with_clone();
        let dry = sync_dry_run(Some(&pm));
        let branch = &pm.created_branches[0].1;
        assert_eq!(
            dry,
            format!(
                "dry-run: would fetch {branch} -> {} (clone {})",
                review_ref(branch),
                clone.display()
            )
        );
        let status = sync_status(false, true, Some(&pm));
        assert_eq!(
            status,
            format!("Git sync: OFF (safe)\nNotify on commit: ON\nBranch: {branch}")
        );
        assert!(sync_status(true, false, None).ends_with("No source branch created yet"));
    }

    #[test]
    fn sync_now_then_apply_fast_forwards_the_source() {
        let (_tmp, mut pm, clone) = repo_with_clone();
        ensure_source_branch(&mut pm).unwrap();
        commit(&clone, "agent.txt");
        let targets = sync_targets(&pm);
        let (src, wt, branch) = (
            targets[0].source.clone(),
            targets[0].clone.clone(),
            targets[0].branch.clone(),
        );
        let msg = sync_all(&targets).unwrap();
        let (source, nanosb_ref) = apply_target(&pm).unwrap();
        assert_eq!(msg, format!("Synced to '{nanosb_ref}'."));
        assert_eq!(
            git(&src, &["rev-parse", &nanosb_ref]),
            git(&clone, &["rev-parse", "HEAD"])
        );
        assert_eq!(
            apply(&source, &nanosb_ref, false).unwrap(),
            format!("Applied {nanosb_ref} into your branch (fast-forward).")
        );
        assert!(src.join("agent.txt").exists());
        // Diverged history: --ff-only refuses and says how to proceed.
        commit(&src, "user.txt");
        commit(&clone, "agent2.txt");
        fetch_review(&src, &wt, &branch).unwrap();
        let err = apply(&source, &nanosb_ref, false).unwrap_err();
        assert!(err.starts_with("Apply failed (non-fast-forward?)"), "{err}");
        assert!(
            err.ends_with("then /apply --force or rebase manually."),
            "{err}"
        );
    }

    /// Who joins a sandbox gets the clone as who made it has it: each repository with
    /// its branch, or nothing.
    #[test]
    fn a_clone_is_known_with_the_branches_it_has() {
        let tmp = tempfile::tempdir().unwrap();
        for (several, label) in [(false, None), (false, Some("own")), (true, None)] {
            let tag = format!("{several}{}", label.is_some());
            let project = tmp.path().join(&tag);
            let repos = match several {
                true => vec![project.join("a"), project.join("b")],
                false => vec![project.clone()],
            };
            for repo in &repos {
                std::fs::create_dir_all(repo).unwrap();
                git(repo, &["init", "-q", "-b", "main"]);
                commit(repo, "f");
            }
            let branch = match label {
                Some(name) => sandbox::BranchStrategy::Named(name.into()),
                None => sandbox::BranchStrategy::Auto,
            };
            let mut made = ProjectMount::detect(&project).unwrap();
            let clones = tmp.path().join("clones").join(&tag);
            let clone = made.setup_in(&clones, "known001", &branch).unwrap();
            let known = mount_on(&clone, &project, label.map(String::from)).unwrap();
            assert_eq!(known.worktree_base, made.worktree_base);
            assert_eq!(known.created_branches, made.created_branches);
            assert_eq!(known.created_branches.len(), repos.len());

            // What only the clone has, but not the empty places of mounts.
            assert_eq!(ignored_in(&known), Vec::<String>::new());
            let last = match several {
                true => clone.join("b"),
                false => clone.clone(),
            };
            std::fs::write(last.join(".gitignore"), "/.env\n/deep/\n/empty*\n").unwrap();
            for (file, text) in [(".env", "K=1"), ("empty", ""), ("deep/x", "x")] {
                std::fs::create_dir_all(last.join(file).parent().unwrap()).unwrap();
                std::fs::write(last.join(file), text).unwrap();
            }
            std::fs::create_dir(last.join("empty-dir")).unwrap();
            let names = [".env", "deep/"].map(|n| match several {
                true => Path::new("b").join(n).to_string_lossy().into_owned(),
                false => n.to_string(),
            });
            assert_eq!(ignored_in(&known), names);

            let last = known.created_branches.last().unwrap();
            let repo = match several {
                true => clone.join(last.0.file_name().unwrap()),
                false => clone.clone(),
            };
            git(&repo, &["branch", "-m", &last.1, "other"]);
            assert!(mount_on(&clone, &project, label.map(String::from)).is_none());
        }
    }

    /// The copy of a folder without git is the sandbox's: no command takes it
    /// for the project's repository, and the host runs no git there.
    #[cfg(unix)]
    #[test]
    fn a_copied_folder_is_no_repository_to_work_in() {
        let tmp = tempfile::tempdir().unwrap();
        let folder = tmp.path().join("notes");
        std::fs::create_dir(&folder).unwrap();
        std::fs::write(folder.join("a"), "a").unwrap();
        let mut pm = ProjectMount::detect(&folder).unwrap();
        let clone = pm
            .setup_in(
                &tmp.path().join("clones"),
                "copied01",
                &sandbox::BranchStrategy::Auto,
            )
            .unwrap();
        let branch = "nanosb/copied01".to_string();
        pm.created_branches = vec![(clone.clone(), branch.clone())];
        let marker = tmp.path().join("ran");
        let run = format!("touch '{}'; cat", marker.display());
        git(&clone, &["config", "filter.x.smudge", &run]);
        git(&clone, &["config", "filter.x.clean", &run]);
        git(&clone, &["config", "core.fsmonitor", &run]);
        std::fs::write(clone.join(".gitattributes"), "* filter=x\n").unwrap();
        std::fs::write(clone.join("a"), "b").unwrap();
        let review = "refs/nanosb/copied01";
        git(&clone, &["update-ref", review, "HEAD"]);

        let why = |e: String| assert!(e.contains("the copy a sandbox works in"), "{e}");
        why(sync_all(&sync_targets(&pm)).unwrap_err());
        why(pm.create_source_branch_and_fetch().unwrap_err());
        why(apply_target(&pm).unwrap_err());
        why(UserRepo::of(&clone, Some(&clone)).unwrap_err());
        assert!(pm.review_target().is_none());
        let input = CommitSyncInput {
            worktree: Some(clone.clone()),
            created_branches: pm.created_branches.clone(),
            last_known_head: Some("0".repeat(40)),
            sync_override: Some(true),
        };
        let polled = compute_project_commits(&[input], true, true);
        assert!(!polled.notifications.iter().any(|n| n.1.contains("Synced")));
        assert!(!marker.exists());
    }

    /// Files in Git LFS come with their content where the user has `git-lfs`;
    /// otherwise the message says what to do.
    #[cfg(unix)]
    #[test]
    fn apply_brings_the_contents_in_git_lfs() {
        let (_tmp, mut pm, clone) = repo_with_clone();
        let content = "content";
        let oid = "ed7002b439e9ac845f22357d822bac1444730fbdb6016d3ec9432297b9ec9f73";
        let at = clone.join(".git/lfs/objects/ed/70");
        std::fs::create_dir_all(&at).unwrap();
        std::fs::write(at.join(oid), content).unwrap();
        std::fs::write(clone.join(".gitattributes"), "*.bin filter=lfs -text\n").unwrap();
        let pointer =
            format!("version https://git-lfs.github.com/spec/v1\noid sha256:{oid}\nsize 7\n");
        std::fs::write(clone.join("a b.bin"), &pointer).unwrap();
        git(&clone, &["add", "-A"]);
        git(&clone, &["commit", "-qm", "lfs"]);
        pm.create_source_branch_and_fetch().unwrap();
        let (source, review) = apply_target(&pm).unwrap();
        let file = source.path().join("a b.bin");
        let there = Command::new("git").args(["lfs", "version"]).output();
        let installed = there.is_ok_and(|o| o.status.success());
        // As this computer is set up: either the content or what to do.
        let said = apply(&source, &review, false).unwrap();
        let has = std::fs::read_to_string(&file).unwrap();
        assert!(has == pointer || (installed && has == content), "{has}");
        let told = said.contains("a b.bin still hold only a pointer");
        assert_eq!(told, has == pointer, "{said}");
        if !installed {
            eprintln!("SKIPPED: no git-lfs");
            return;
        }
        git(source.path(), &["lfs", "install", "--local"]);
        git(source.path(), &["reset", "-q", "--hard", "HEAD~"]);
        let said = apply(&source, &review, false).unwrap();
        assert!(said.ends_with("(fast-forward)."), "{said}");
        assert_eq!(std::fs::read_to_string(&file).unwrap(), content);
        assert_eq!(git(source.path(), &["status", "--porcelain"]), "");
    }

    /// A clone is saved in its own project only; once that was moved, in one
    /// that has the history it was made from.
    #[test]
    fn a_clone_is_saved_in_its_own_project_only() {
        let (tmp, pm, clone) = repo_with_clone();
        let own = pm.source_path.canonicalize().unwrap();
        // As it was made in the real clones folder: by its remote.
        let hash = sandbox::project::clones_dir(&pm.source_path);
        let dir = tmp.path().join(hash.file_name().unwrap());
        std::fs::create_dir_all(&dir).unwrap();
        let at = dir.join("one");
        std::fs::rename(&clone, &at).unwrap();
        let (other, empty) = (tmp.path().join("other"), tmp.path().join("empty"));
        for d in [&other, &empty] {
            std::fs::create_dir(d).unwrap();
            git(d, &["init", "-q", "-b", "main"]);
        }
        std::fs::write(other.join("o"), "o").unwrap();
        git(&other, &["add", "o"]);
        git(&other, &["commit", "-q", "-m", "other"]);

        let found = project_for(&at, None, &other).unwrap();
        assert_eq!((&found.path, &found.former), (&own, &None));
        assert_eq!(project_for(&at, Some(&own), &other).unwrap(), found);
        for wrong in [&other, &empty] {
            let why = project_for(&at, Some(wrong), &own).unwrap_err();
            assert!(why.contains("is a clone of"), "{why}");
        }
        let moved = tmp.path().join("moved");
        std::fs::rename(&own, &moved).unwrap();
        for wrong in [&other, &empty] {
            for given in [Some(wrong.as_path()), None] {
                let why = project_for(&at, given, wrong).unwrap_err();
                assert!(why.contains("none of the history"), "{why}");
            }
        }
        let found = project_for(&at, None, &moved).unwrap();
        assert_eq!(found.path, moved);
        assert_eq!(found.former.as_deref(), Some(pm.source_path.as_path()));
    }

    #[test]
    fn discard_resets_the_clone_to_base() {
        let (_tmp, _pm, clone) = repo_with_clone();
        let base = git(&clone, &["rev-parse", "HEAD"]);
        commit(&clone, "agent.txt");
        let msg = discard(&clone, &base, Some("no-such-sandbox"), &STAYS, || {
            Guest::NotAsked
        })
        .unwrap();
        assert_eq!(
            msg,
            format!(
                "Discarded agent changes; clone reset to {}.",
                short_sha(&base)
            )
        );
        assert!(!clone.join("agent.txt").exists());
        assert_eq!(git(&clone, &["rev-parse", "HEAD"]), base);
        assert_eq!(discard_guest_args(&base)[1], sandbox::deploy::GUEST_HOME);
        // A clone whose .git is a file (a worktree link) is refused.
        let fake = tempfile::tempdir().unwrap();
        std::fs::write(fake.path().join(".git"), "gitdir: /elsewhere").unwrap();
        assert_eq!(
            discard(fake.path(), &base, None, &STAYS, || Guest::NotAsked).unwrap_err(),
            "Discard refused: .git is not a real directory, so git was not run on it. Nothing was changed."
        );
    }

    /// What every sandbox that works in `clone` has in its folder `dir`.
    fn records(dir: &Path, clone: &Path) {
        std::fs::create_dir_all(dir).unwrap();
        let named = serde_json::json!({"mounts": [{"host_path": clone}]}).to_string();
        for file in ["config.json", "deploy.json"] {
            std::fs::write(dir.join(file), &named).unwrap();
        }
    }

    /// One who asked for a `/discard` and stays.
    const STAYS: Asker = Asker {
        leaves: &|| false,
        down_within: &|| std::time::Duration::ZERO,
        host_begins: &|| {},
    };

    /// The TUI of v0.3.0 made a clone and had the sandbox work in the project's own
    /// folder: a reset in the guest would take the user's files there. A panel can join
    /// such a sandbox, as long as it runs.
    #[test]
    fn a_guest_that_works_elsewhere_is_never_reset() {
        let (tmp, _pm, clone) = repo_with_clone();
        let base = git(&clone, &["rev-parse", "HEAD"]);
        commit(&clone, "agent.txt");
        let root = tmp.path().join("sandboxes");
        let web = root.join("web");
        std::fs::create_dir_all(&web).unwrap();
        let state = |state: &str, pid: Option<u32>| {
            let state = serde_json::json!({
                "sandbox_name": "web", "state": state, "pid": null, "exit_code": null,
                "started_at": "t", "config_hash": "h", "supervisor_pid": pid,
            });
            std::fs::write(web.join("state.json"), state.to_string()).unwrap();
        };
        let mounts = |host: &Path| {
            let mounts = serde_json::json!([{
                "tag": "nanosb-0", "host_path": host, "target": "/home/developer",
            }]);
            let deploy = serde_json::json!({
                "config_json": "{}", "extra_mounts_json": mounts.to_string(),
            });
            std::fs::write(web.join("deploy.json"), deploy.to_string()).unwrap();
            std::fs::write(web.join("config.json"), r#"{"workspace_mode":"shared"}"#).unwrap();
        };
        state("running", Some(std::process::id()));
        mounts(&tmp.path().join("project"));
        let why = discard_in(&root, &clone, &base, Some("web"), &STAYS, || {
            panic!("the guest was asked")
        })
        .unwrap_err();
        assert!(why.contains("does not work in this clone"), "{why}");
        assert!(clone.join("agent.txt").exists());
        mounts(&clone);
        let done = discard_in(&root, &clone, &base, Some("web"), &STAYS, || Guest::Done);
        assert_eq!(done, Ok(discarded_in_guest(&base)));
        // Records that can't be read, or not all of them, say nothing of the clone.
        for file in ["config.json", "deploy.json"] {
            for broken in [true, false] {
                mounts(&clone);
                let file = web.join(file);
                match broken {
                    true => std::fs::write(&file, "{\"half").unwrap(),
                    false => {
                        std::fs::remove_file(&file).unwrap();
                        std::fs::create_dir(&file).unwrap();
                    }
                }
                let why = discard_in(&root, &clone, &base, Some("web"), &STAYS, || {
                    panic!("the guest was asked: {}, {broken}", file.display())
                })
                .unwrap_err();
                assert!(why.contains("can't be read"), "{why}");
                if !broken {
                    std::fs::remove_dir(&file).unwrap();
                }
            }
        }
        // Once it is stopped the host resets the clone, which is nobody else's. The guest
        // is not asked then either: a restart may bring it back at any moment.
        mounts(&tmp.path().join("project"));
        state("stopped", None);
        discard_in(&root, &clone, &base, Some("web"), &STAYS, || {
            panic!("the guest was asked")
        })
        .unwrap();
        assert!(!clone.join("agent.txt").exists());
    }

    /// A reset that the guest did not finish, as it was cut off: the user is told that
    /// some files may be reset, and, when they leave and their sandbox goes down with that,
    /// the host finishes it.
    #[test]
    fn a_reset_that_was_cut_off_is_finished_or_told() {
        use std::time::Duration;
        let (tmp, _pm, clone) = repo_with_clone();
        let base = git(&clone, &["rev-parse", "HEAD"]);
        commit(&clone, "agent.txt");
        // As a git that was ended leaves it.
        std::fs::write(clone.join(".git/index.lock"), "").unwrap();
        let root = tmp.path().join("sandboxes");
        let web = root.join("web");
        records(&web, &clone);
        let state = |state: &str, pid: Option<u32>| {
            let state = serde_json::json!({
                "sandbox_name": "web", "state": state, "pid": null, "exit_code": null,
                "started_at": "t", "config_hash": "h", "supervisor_pid": pid,
            });
            let tmp = web.join("state.tmp");
            std::fs::write(&tmp, state.to_string()).unwrap();
            std::fs::rename(&tmp, web.join("state.json")).unwrap();
        };
        state("running", Some(std::process::id()));
        let own = Some("web");
        let why = discard_in(&root, &clone, &base, own, &STAYS, || Guest::Failed).unwrap_err();
        assert!(why.contains("may be reset in part"), "{why}");
        let why = discard_in(&root, &clone, &base, own, &STAYS, || Guest::NotAsked).unwrap_err();
        assert!(!why.contains("in part"), "{why}");
        // They leave while the guest resets, and the sandbox stays up for too long.
        let leaves = std::cell::Cell::new(false);
        let begun = std::cell::Cell::new(false);
        let (they_leave, begins) = (|| leaves.get(), || begun.set(true));
        let (short, long) = (|| Duration::from_millis(100), || Duration::from_secs(60));
        let asker = |within| Asker {
            leaves: &they_leave,
            down_within: within,
            host_begins: &begins,
        };
        let cut = || {
            leaves.set(true);
            Guest::Failed
        };
        let why = discard_in(&root, &clone, &base, own, &asker(&short), cut).unwrap_err();
        assert!(
            why.contains("may be reset in part") && !begun.get(),
            "{why}"
        );
        // Nothing of it was begun.
        leaves.set(false);
        let not_asked = || {
            leaves.set(true);
            Guest::NotAsked
        };
        let why = discard_in(&root, &clone, &base, own, &asker(&long), not_asked).unwrap_err();
        assert!(why.contains("given up"), "{why}");
        assert!(clone.join("agent.txt").exists());
        // It goes down.
        leaves.set(false);
        std::thread::scope(|s| {
            s.spawn(|| {
                std::thread::sleep(Duration::from_millis(300));
                state("stopped", None);
            });
            let done = discard_in(&root, &clone, &base, own, &asker(&long), cut);
            assert!(done.unwrap().contains("clone reset to"));
        });
        assert!(begun.get() && !clone.join("agent.txt").exists());
        let lock = clone.join(".git/index.lock");
        assert!(!lock.exists());

        // The user commits there now, with an editor: nothing is reset under that.
        commit(&clone, "more.txt");
        std::fs::write(&lock, "").unwrap();
        let later = std::time::SystemTime::now() + Duration::from_secs(1);
        let file = std::fs::File::options().write(true).open(&lock).unwrap();
        file.set_modified(later).unwrap();
        let why = discard_in(&root, &clone, &base, own, &STAYS, || Guest::NotAsked).unwrap_err();
        assert!(why.contains("index.lock is there"), "{why}");
        assert!(why.contains("Nothing was changed"), "{why}");
        assert!(lock.exists() && clone.join("more.txt").exists());
        // Unless its guest had begun.
        let why = discard_in(&root, &clone, &base, own, &STAYS, || Guest::Failed).unwrap_err();
        assert!(why.contains("may be reset in part"), "{why}");
        assert!(!why.contains("Nothing was changed"), "{why}");
    }

    /// One that runs without records is not said to run in the clone: nobody knows.
    #[test]
    fn who_runs_without_records_may_work_in_any_clone() {
        let (tmp, _pm, clone) = repo_with_clone();
        let base = git(&clone, &["rev-parse", "HEAD"]);
        let root = tmp.path().join("sandboxes");
        let odd = root.join("odd");
        std::fs::create_dir_all(&odd).unwrap();
        let state = serde_json::json!({
            "sandbox_name": "odd", "state": "running", "pid": null, "exit_code": null,
            "started_at": "t", "config_hash": "h", "supervisor_pid": std::process::id(),
        });
        std::fs::write(odd.join("state.json"), state.to_string()).unwrap();
        let ask = || discard_in(&root, &clone, &base, None, &STAYS, || Guest::NotAsked);
        let why = ask().unwrap_err();
        assert!(why.contains("records do not say"), "{why}");
        assert!(why_busy(&root, "odd", &clone).contains("records do not say"));
        // They say so, and then that it is another one.
        let config = |path: &Path| {
            let config = serde_json::json!({ "mounts": [{ "host_path": path }] });
            std::fs::write(odd.join("config.json"), config.to_string()).unwrap();
        };
        config(&clone);
        let why = ask().unwrap_err();
        assert!(why.contains("runs in the same clone"), "{why}");
        assert!(why_busy(&root, "odd", &clone).ends_with("runs in it"));
        config(tmp.path());
        ask().unwrap();
    }

    /// Nobody's files are reset under them: who runs or starts there is asked first, a
    /// fork too, and a start that comes later finds that the clone is being reset.
    #[test]
    fn a_clone_is_not_reset_under_a_start() {
        use sandbox::project::reset_under_way;
        let (tmp, _pm, clone) = repo_with_clone();
        let base = git(&clone, &["rev-parse", "HEAD"]);
        commit(&clone, "agent.txt");
        let root = tmp.path().join("sandboxes");
        for (own, other) in [("web", "web"), ("web", "fork")] {
            let claim = crate::starting::claim(&root.join(other)).unwrap();
            claim.works_in(&clone);
            // (The guest of one that only starts can't do it yet.)
            let guest = || {
                assert_eq!(other, own, "the fork is asked about first");
                Guest::NotAsked
            };
            let why = discard_in(&root, &clone, &base, Some(own), &STAYS, guest).unwrap_err();
            assert!(
                why.contains(&format!("'{other}' is being started")),
                "{why}"
            );
            assert!(clone.join("agent.txt").exists());
            drop(claim);
        }
        // One that has not said yet what it works in: by then the clone is held.
        let web = root.join("web");
        let claim = crate::starting::claim(&web).unwrap();
        assert!(!reset_under_way(&clone));
        std::thread::scope(|s| {
            let discard =
                s.spawn(|| discard_in(&root, &clone, &base, None, &STAYS, || Guest::NotAsked));
            let until = std::time::Instant::now() + RECORDS_WAIT;
            while !reset_under_way(&clone) {
                assert!(std::time::Instant::now() < until && !discard.is_finished());
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            claim.works_in(&tmp.path().join("elsewhere"));
            discard.join().unwrap().unwrap();
        });
        assert!(!clone.join("agent.txt").exists() && !reset_under_way(&clone));
        drop(claim);

        // The guest could do it, but a fork runs there: nobody's work is lost. Without
        // the fork the guest does it, with the clone held.
        let fork = root.join("fork");
        records(&fork, &clone);
        records(&web, &clone);
        let state = |state: &str, pid: Option<u32>| {
            let state = serde_json::json!({
                "sandbox_name": "fork", "state": state, "pid": null, "exit_code": null,
                "started_at": "t", "config_hash": "h", "supervisor_pid": pid,
            });
            std::fs::write(fork.join("state.json"), state.to_string()).unwrap();
        };
        state("running", Some(std::process::id()));
        let asked = std::cell::Cell::new(0);
        let guest = || {
            assert!(reset_under_way(&clone));
            asked.set(asked.get() + 1);
            Guest::Done
        };
        let why = discard_in(&root, &clone, &base, Some("web"), &STAYS, guest).unwrap_err();
        assert!(why.contains("'fork' runs in the same clone"), "{why}");
        assert_eq!(asked.get(), 0);
        state("stopped", None);
        // Who leaves before begins nothing.
        let left = Asker {
            leaves: &|| true,
            ..STAYS
        };
        let why = discard_in(&root, &clone, &base, Some("web"), &left, guest).unwrap_err();
        assert!(why.contains("given up"), "{why}");
        assert_eq!(asked.get(), 0);
        let said = discard_in(&root, &clone, &base, Some("web"), &STAYS, guest).unwrap();
        assert_eq!((said, asked.get()), (discarded_in_guest(&base), 1));
    }

    #[test]
    fn mounts_list_the_clone_and_its_sources() {
        let none = mount_lines(&mounts(None));
        assert_eq!(
            none[1],
            "  (no project mount; sandbox has its own rootfs only)"
        );
        let (_tmp, pm, clone) = repo_with_clone();
        let m = mounts(Some(&pm));
        assert_eq!(
            m.rows,
            vec![MountRow {
                mode: "RW",
                host: clone.clone(),
                guest: sandbox::deploy::GUEST_HOME.into()
            }]
        );
        assert_eq!(m.sources, vec![pm.source_path.clone()]);
        let lines = mount_lines(&m);
        assert_eq!(lines.last().unwrap(), &format!("  {MOUNTS_NOTE}"));
    }
}
