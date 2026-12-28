//! Taking a sandbox's branch from the bundle its guest made (the isolated
//! workspace) into the user's repository.
//!
//! The bundle is the guest's. It is read by handle into a file of the host's,
//! fetched without tags within limits, checked whole by git, and only
//! `refs/nanosb/*` is written: the user's branches change when they merge it, as
//! on macOS and Linux.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use nanosb_platform::beneath::Dir;
use nanosb_platform::limited::{self, Limits};
use nanosb_platform::shell;

/// The largest bundle taken.
const BUNDLE_MAX: u64 = 16 << 30;

/// Flags of every fetch from a guest.
const FETCH: &[&str] = &[
    "-c",
    "protocol.ext.allow=never",
    "-c",
    "fetch.fsckObjects=true",
    // Found in old repositories, and harmless.
    "-c",
    "fetch.fsck.zeroPaddedFilemode=ignore",
    "-c",
    "fetch.fsck.missingSpaceBeforeDate=ignore",
    "-c",
    "fetch.fsck.badTimezone=ignore",
    "-c",
    "gc.auto=0",
    "-c",
    "maintenance.auto=false",
    "fetch",
    "-q",
    "--no-tags",
    "--no-recurse-submodules",
    "--no-write-fetch-head",
];

/// The ref a sandbox's `branch` is saved to (`nanosb/<id>` to
/// `refs/nanosb/<id>`).
pub(super) fn review_ref(branch: &str) -> String {
    format!("refs/nanosb/{}", branch.trim_start_matches("nanosb/"))
}

/// How [`sandbox_branch`] wants the guest's branches listed.
pub(super) const HEADS_FORMAT: &str = "%(HEAD)%(objectname) %(refname)";

/// Which of the guest's branches (`heads`, as [`HEADS_FORMAT`] lists them) is
/// the sandbox's, and its head: the `wanted` one, else one an earlier start
/// made (`nanosb/<8 hex digits>`; the one the clone is on, if it is such), else
/// the one the clone is on.
pub(super) fn sandbox_branch(heads: &str, wanted: &str) -> Option<(String, String)> {
    let all: Vec<(bool, &str, &str)> = heads
        .lines()
        .filter_map(|l| {
            let (id, name) = l.get(1..)?.split_once(' ')?;
            Some((l.starts_with('*'), name.strip_prefix("refs/heads/")?, id))
        })
        .collect();
    let made = |name: &str| {
        let id = name.strip_prefix("nanosb/").unwrap_or_default();
        id.len() == 8 && id.chars().all(|c| c.is_ascii_hexdigit())
    };
    all.iter()
        .find(|(_, name, _)| *name == wanted)
        .or_else(|| all.iter().find(|(on, name, _)| *on && made(name)))
        .or_else(|| all.iter().find(|(_, name, _)| made(name)))
        .or_else(|| all.iter().find(|(on, ..)| *on))
        .map(|(_, name, id)| (name.to_string(), id.to_string()))
}

/// `tips` with the commit each is at, tags followed; one that is at none (a tag of a
/// file) is left out.
pub(super) fn commits_of(
    git: &dyn Fn() -> Command,
    tips: &[(String, String)],
) -> Result<Vec<(String, String)>, String> {
    if tips.is_empty() {
        return Ok(Vec::new());
    }
    let input: String = tips
        .iter()
        .map(|(_, id)| format!("{id}^{{commit}}\n"))
        .collect();
    let mut c = git();
    c.args(["cat-file", "--batch-check=%(objectname) %(objecttype)"]);
    let out = run_bytes_up_to(c, "its saved commits", input.into_bytes(), REFS_MAX)?;
    let out = String::from_utf8_lossy(&out);
    if out.lines().count() != tips.len() {
        return Err("its saved commits could not be read one by one".to_string());
    }
    let at = |line: &str| line.strip_suffix(" commit").map(str::to_string);
    let all = tips.iter().zip(out.lines());
    Ok(all
        .filter_map(|((name, _), line)| Some((name.clone(), at(line)?)))
        .collect())
}

/// Where a sandbox's work goes in the project: names that no other sandbox can have,
/// whatever its branch is called. Kept in the sandbox's folder ([`Place::FILE`]).
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(super) struct Place {
    /// The sandbox's folder this was made for: a fork has a copy of the file, and is
    /// another sandbox.
    of: String,
    /// `<branch>-<16 hex digits>`, in lower case. The digits, from a random number, make
    /// it the sandbox's own; the branch is there for the reader only.
    folder: String,
    /// Made in place of one that was another sandbox's, or could not be read: that one's
    /// main ref is not this sandbox's.
    copied: bool,
    /// The ref the sandbox's branch was written to last, and the commit.
    main: Option<(String, String)>,
    #[serde(skip)]
    file: Option<PathBuf>,
}

impl Place {
    pub const FILE: &'static str = "saved-refs.json";

    /// The folder `dir` as [`Place::of`] names it.
    fn name_of(dir: &Path) -> String {
        let dir = std::fs::canonicalize(dir).unwrap_or_else(|_| dir.to_path_buf());
        dir.display().to_string()
    }

    /// Where the last save put the branch of the sandbox in the folder `sandbox`, if that
    /// is not where its name says ([`elsewhere`]). Nothing once that ref is gone, or a
    /// branch of the user's has it.
    pub fn told(git: &dyn Fn() -> Command, sandbox: &Path, branch: &str) -> Option<String> {
        let text = std::fs::read(sandbox.join(Self::FILE)).ok()?;
        let known: Self = serde_json::from_slice(&text).ok()?;
        let (main, _) = known.main.as_ref()?;
        let own = known.of == Self::name_of(sandbox) && known.is_sound();
        if !own || *main != known.own_main() {
            return None;
        }
        let mut new = git();
        new.args(["rev-list", "-1", main, "--not", "--branches"]);
        let new = run(new, "").is_ok_and(|new| !new.is_empty());
        new.then(|| elsewhere(main, branch))
    }

    /// That of the sandbox in the folder `sandbox`, made at its first save. Without such
    /// a folder: the one of `dir`, which is this run's.
    pub fn of(sandbox: Option<&Path>, dir: &Path, branch: &str) -> Result<Self, String> {
        let of = Self::name_of(sandbox.unwrap_or(dir));
        let file = sandbox.map(|d| d.join(Self::FILE));
        let mut copied = false;
        if let Some(file) = &file {
            match std::fs::read(file) {
                Ok(text) => match serde_json::from_slice::<Self>(&text) {
                    Ok(known) if known.of == of && known.is_sound() => {
                        return Ok(Self {
                            file: Some(file.clone()),
                            ..known
                        })
                    }
                    _ => copied = true,
                },
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => return Err(format!("{}: {e}", file.display())),
            }
        }
        let own = match sandbox {
            Some(_) => digest(&format!("{} {of}", uuid::Uuid::new_v4())),
            None => digest(&of),
        };
        let readable: String = branch
            .trim_start_matches("nanosb/")
            .chars()
            .map(|c| match c.is_ascii_alphanumeric() {
                true => c.to_ascii_lowercase(),
                false => '-',
            })
            .take(32)
            .collect();
        let place = Self {
            of,
            folder: format!("{}-{own}", readable.trim_matches('-')),
            copied,
            main: None,
            file,
        };
        let place = Self {
            folder: place.folder.trim_start_matches('-').to_string(),
            ..place
        };
        place.store()?;
        Ok(place)
    }

    /// It becomes part of ref names and git's arguments.
    fn is_sound(&self) -> bool {
        let plain = |c: u8| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'-';
        self.folder.len() >= 16
            && self.folder.bytes().all(plain)
            && !self.folder.starts_with('-')
            && self
                .main
                .as_ref()
                .is_none_or(|(name, _)| name.starts_with("refs/nanosb/") && ref_name_ok(name))
    }

    fn store(&self) -> Result<(), String> {
        let Some(file) = &self.file else {
            return Ok(());
        };
        let text = serde_json::to_vec(self).map_err(|e| e.to_string())?;
        write_whole(file, &text).map_err(|e| format!("{}: {e}", file.display()))
    }

    /// The folder of the sandbox's work beside its branch.
    fn side(&self) -> String {
        format!("refs/nanosb-more/{}", self.folder)
    }

    /// The ref of its branch where [`review_ref`] is not its own.
    fn own_main(&self) -> String {
        format!("refs/nanosb/{}", self.folder)
    }
}

/// Said of a sandbox whose `branch` is saved to `dest`, a ref of its own, which is plain
/// ([`shell::is_plain`]).
fn elsewhere(dest: &str, branch: &str) -> String {
    format!(
        "The sandbox's branch is saved as {dest} (`git merge {dest}`), not as {}: that is another sandbox's, or can't be there beside another ref, or is no plain name.",
        shell::cleaned(&review_ref(branch))
    )
}

/// Write `file` whole or not at all.
fn write_whole(file: &Path, text: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    let new = file.with_extension("new");
    let mut f = std::fs::File::create(&new)?;
    f.write_all(text)?;
    f.sync_all()?;
    drop(f);
    std::fs::rename(&new, file)
}

/// What git may use for a guest's bundle, as for a clone elsewhere.
const LIMITS: Limits = Limits {
    time: Duration::from_secs(15 * 60),
    idle: Duration::from_secs(3 * 60),
    memory: 4 << 30,
    output: 1 << 20,
    cut_output: false,
};

thread_local! {
    /// What ends the git of this thread at once ([`Stopping::on`]).
    static STOP: std::cell::RefCell<Option<std::sync::Arc<std::sync::atomic::AtomicBool>>> =
        const { std::cell::RefCell::new(None) };
    /// Where the git of this thread counts as progress.
    static MOVED: std::cell::RefCell<Option<std::sync::Arc<std::sync::atomic::AtomicU64>>> =
        const { std::cell::RefCell::new(None) };
}

/// While it lives, every git this thread runs here ends once `stop` is set, and counts as
/// progress for as long as it runs: one that does nothing is ended by its own limits.
pub(super) struct Stopping;

impl Stopping {
    pub fn on(progress: &Progress) -> Self {
        STOP.with(|s| *s.borrow_mut() = Some(progress.stop.clone()));
        MOVED.with(|m| *m.borrow_mut() = Some(progress.moved.clone()));
        Stopping
    }
}

/// What ends the git of this thread, and where it counts ([`Stopping::on`]).
pub(super) fn progress() -> Progress {
    let none = Progress::default();
    Progress {
        stop: STOP.with(|s| s.borrow().clone()).unwrap_or(none.stop),
        moved: MOVED.with(|m| m.borrow().clone()).unwrap_or(none.moved),
    }
}

impl Drop for Stopping {
    fn drop(&mut self) {
        STOP.with(|s| *s.borrow_mut() = None);
        MOVED.with(|m| *m.borrow_mut() = None);
    }
}

/// Counts as progress every second until it is dropped, and then once more.
struct Beat {
    moved: Option<std::sync::Arc<std::sync::atomic::AtomicU64>>,
    _alive: std::sync::Arc<()>,
}

impl Beat {
    fn start() -> Self {
        let moved = MOVED.with(|m| m.borrow().clone());
        let alive = std::sync::Arc::new(());
        if let Some(moved) = moved.clone() {
            let runs = std::sync::Arc::downgrade(&alive);
            std::thread::spawn(move || {
                for n in 1u64.. {
                    std::thread::sleep(Duration::from_millis(100));
                    if runs.strong_count() == 0 {
                        return;
                    }
                    if n % 10 == 0 {
                        moved.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    }
                }
            });
        }
        Beat {
            moved,
            _alive: alive,
        }
    }
}

impl Drop for Beat {
    fn drop(&mut self) {
        if let Some(moved) = &self.moved {
            moved.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        }
    }
}

/// Whether the git of this thread is followed ([`Stopping::on`]).
pub(super) fn followed() -> bool {
    STOP.with(|s| s.borrow().is_some())
}

pub(super) fn stopped() -> bool {
    STOP.with(|s| {
        s.borrow()
            .as_ref()
            .is_some_and(|f| f.load(std::sync::atomic::Ordering::SeqCst))
    })
}

pub(super) fn run(c: Command, what: &str) -> Result<String, String> {
    run_with(c, what, Vec::new())
}

/// [`run`] for a list of refs, of which a project can have very many.
pub(super) fn run_refs(c: Command, what: &str) -> Result<String, String> {
    let out = run_bytes_up_to(c, what, Vec::new(), REFS_MAX)?;
    Ok(String::from_utf8_lossy(&out).trim().to_string())
}

/// [`run`] with `input` on its standard input.
fn run_with(c: Command, what: &str, input: Vec<u8>) -> Result<String, String> {
    let out = run_bytes(c, what, input)?;
    Ok(String::from_utf8_lossy(&out).trim().to_string())
}

/// [`run_with`], its output as git wrote it.
fn run_bytes(c: Command, what: &str, input: Vec<u8>) -> Result<Vec<u8>, String> {
    run_bytes_up_to(c, what, input, LIMITS.output)
}

/// [`run_bytes`] with up to `output` bytes of output.
fn run_bytes_up_to(c: Command, what: &str, input: Vec<u8>, output: u64) -> Result<Vec<u8>, String> {
    let never = std::sync::atomic::AtomicBool::new(false);
    let stop = STOP.with(|s| s.borrow().clone());
    let flag = stop.as_deref().unwrap_or(&never);
    let limits = Limits { output, ..LIMITS };
    let _beat = Beat::start();
    let out =
        limited::run_in(c, input, limits, None, flag).map_err(|e| format!("{what}: git: {e}"))?;
    if !out.status.success() {
        let why = String::from_utf8_lossy(&out.stderr);
        return Err(format!("{what}: {}", why.trim()));
    }
    Ok(out.stdout)
}

/// Fetch `branch` from the bundle `name` in the shared folder `shared` into the
/// repository `git` runs in, by way of `private`, a folder of the host's, to the refs
/// of `place`. What a rewritten branch had before is kept as `<ref>-moved-<n>`. `ledger`: where the contents in
/// Git LFS that are still to come are kept ([`Ledger`]).
///
/// `since`: the bundle leaves out what that says; no `name` where nothing is new. Fails
/// where the project has not all of the rest.
#[allow(clippy::too_many_arguments)]
pub(super) fn fetch_bundle(
    git: &dyn Fn() -> Command,
    shared: &Path,
    name: Option<&str>,
    private: &Path,
    branch: &str,
    place: &mut Place,
    ledger: Option<&Path>,
    since: Option<&Since<'_>>,
) -> Result<Fetched, String> {
    std::fs::create_dir_all(private).map_err(|e| format!("{}: {e}", private.display()))?;
    let bundle = private.join("in.bundle");
    let _ = std::fs::remove_file(&bundle);
    if let Some(name) = name {
        Dir::open(shared)
            .and_then(|d| copy_counted(&d, name, &bundle, BUNDLE_MAX))
            .map_err(|e| format!("the sandbox's bundle: {e}"))?;
    }
    let file = name.map(|_| bundle.as_path());
    let done = fetch_file(git, file, branch, place, ledger, since);
    let _ = std::fs::remove_file(&bundle);
    done
}

/// What a fetch that leaves out the commits an earlier one brought goes by.
pub(super) struct Since<'a> {
    /// Those commits: the project has them, on refs of its own.
    pub had: &'a [String],
    /// The guest's refs, each as `<id> <name>`. A bundle has none that is at a commit
    /// it leaves out.
    pub refs: &'a str,
}

/// A ref of the guest's, by the name it has there. On the host it never gets that name
/// as it is: the disk can take two of them for one (`Fix` and `fix`), or refuse one
/// (`aux`).
#[derive(Debug, Clone, PartialEq, Eq)]
struct Came {
    id: String,
    /// One that is not UTF-8 is shown as far as it can be, with its commit: two of them
    /// may look the same.
    name: String,
    /// As it is in the guest, byte for byte.
    raw: Vec<u8>,
}

/// The refs in `text`, each as `<id> <name>`, that a save takes, and those whose names
/// git would not take.
fn refs_in(text: &[u8]) -> Result<(Vec<Came>, Vec<String>), String> {
    let hex = |id: &str| id.len() >= 40 && id.bytes().all(|b| b.is_ascii_hexdigit());
    let taken = [&b"refs/heads/"[..], b"refs/tags/", b"refs/nanosb-out/"];
    let (mut out, mut odd) = (Vec::new(), Vec::new());
    for line in text.split(|b| *b == b'\n').filter(|l| !l.is_empty()) {
        let at = line.iter().position(|b| *b == b' ');
        let (id, raw) = at
            .map(|at| (&line[..at], &line[at + 1..]))
            .unwrap_or_default();
        if !taken.iter().any(|p| raw.starts_with(p)) && at.is_some() {
            continue;
        }
        let id = String::from_utf8_lossy(id).into_owned();
        if !hex(&id) {
            return Err("a ref that can't be read".to_string());
        }
        let mut name = String::from_utf8_lossy(raw).into_owned();
        // (What the guest says comes as text, with this sign for such bytes already.)
        if name.contains(char::REPLACEMENT_CHARACTER) {
            name = format!("{name}-{}", &id[..8]);
        }
        match ref_name_ok(&name) {
            true => out.push(Came {
                id,
                name,
                raw: raw.to_vec(),
            }),
            false => odd.push(name),
        }
    }
    Ok((out, odd))
}

/// The sandbox's branch among `came`: `main`, else, where that is not UTF-8, the name it
/// is shown by ([`Came::name`]). (Another branch can be called so too.)
fn main_of<'a>(came: &'a [Came], main: &str) -> Option<&'a Came> {
    let shown = |c: &&Came| c.name == format!("{main}-{}", &c.id[..8]);
    let exact = came.iter().find(|c| c.name == main);
    exact.or_else(|| came.iter().find(shown))
}

/// Those of `since.refs` that are not in `came`, which no bundle had. Only where the
/// project has their commits on its own refs or in `since.had`: the guest says which,
/// and proves nothing by it.
fn unmoved(
    g: &dyn Fn(&[&str]) -> Command,
    came: &[Came],
    since: &Since<'_>,
) -> Result<Vec<Came>, String> {
    let names: std::collections::HashSet<&str> = came.iter().map(|c| c.name.as_str()).collect();
    let (mut rest, _) = refs_in(since.refs.as_bytes())?;
    rest.retain(|r| !names.contains(r.name.as_str()));
    if rest.is_empty() {
        return Ok(rest);
    }
    let mut revs: String = rest.iter().map(|r| format!("{}\n", r.id)).collect();
    revs.extend(since.had.iter().map(|id| format!("^{id}\n")));
    let ask = g(&["rev-list", "-1", "--stdin", "--not", "--branches", "--tags"]);
    match run_with(ask, "what it has already", revs.into_bytes())?.is_empty() {
        true => Ok(rest),
        false => Err("the project has not all that came before".to_string()),
    }
}

/// Copy the guest's file `name` of `dir` to the new file `to`, at most `max`
/// bytes, by pieces: each counts as progress, and a stop ends it.
fn copy_counted(dir: &Dir, name: &str, to: &Path, max: u64) -> std::io::Result<()> {
    use std::io::{Read, Write};
    let from = dir.file(name)?;
    if from.metadata()?.len() > max {
        return Err(std::io::Error::other(format!(
            "larger than {} GB",
            max >> 30
        )));
    }
    let mut out = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(to)?;
    let mut input = from.take(max + 1);
    let mut buf = vec![0u8; 1 << 20];
    loop {
        if stopped() {
            return Err(std::io::Error::other("stopped"));
        }
        let n = input.read(&mut buf)?;
        if n == 0 {
            return Ok(());
        }
        out.write_all(&buf[..n])?;
    }
}

fn fetch_file(
    git: &dyn Fn() -> Command,
    bundle: Option<&Path>,
    branch: &str,
    place: &mut Place,
    ledger: Option<&Path>,
    since: Option<&Since<'_>>,
) -> Result<Fetched, String> {
    let g = |args: &[&str]| {
        let mut c = git();
        c.args(args);
        c
    };
    // Each to a number: see [`Came`]. They hold the commits until the refs are written.
    let incoming = format!("refs/nanosb-incoming/{}", std::process::id());
    let main = format!("refs/heads/{branch}");
    let fetch = || -> Result<(Vec<Came>, Vec<String>), String> {
        let Some(bundle) = bundle else {
            return Ok(Default::default());
        };
        let mut heads = g(&["bundle", "list-heads"]);
        heads.arg(bundle);
        let heads = run_bytes_up_to(heads, "the sandbox's branches", Vec::new(), REFS_MAX)?;
        let (came, mut left) = refs_in(&heads)?;
        // Only what no ref of the project is at: a project can have thousands of tags,
        // and git takes long for that many. Each commit once, however many refs it has.
        let theirs = run_bytes_up_to(
            g(&["for-each-ref", "--format=%(objectname) %(refname)"]),
            "the project's refs",
            Vec::new(),
            REFS_MAX,
        )?;
        let theirs = String::from_utf8_lossy(&theirs).into_owned();
        // (One of a fetch may go at any moment.)
        let stays = |(id, name): (&'_ str, &str)| {
            (!name.starts_with("refs/nanosb-incoming/")).then_some(id.to_string())
        };
        let mut there: std::collections::HashSet<String> = theirs
            .lines()
            .filter_map(|l| stays(l.split_once(' ')?))
            .collect();
        let mut specs = Vec::new();
        let mut asked: Vec<&str> = Vec::new();
        // (The branch first; the second time it is there.)
        for c in main_of(&came, &main).into_iter().chain(&came) {
            // (The rest is more than a save keeps: `others`.)
            if asked.len() > MORE_MAX || !there.insert(c.id.clone()) {
                continue;
            }
            specs.push(b'+');
            specs.extend(&c.raw);
            specs.extend(format!(":{incoming}/{}\n", asked.len()).bytes());
            asked.push(&c.id);
        }
        if !asked.is_empty() {
            let mut fetch = g(FETCH);
            fetch.arg("--stdin").arg(bundle);
            run_with(fetch, "fetch the sandbox branch", specs)?;
        }
        // What the bundle says it has is what came.
        let format = "--format=%(objectname) %(refname)";
        let listed = g(&["for-each-ref", format, &incoming]);
        let listed = run_bytes_up_to(listed, "what came", Vec::new(), REFS_MAX)?;
        let listed = String::from_utf8_lossy(&listed).into_owned();
        let listed: std::collections::HashSet<&str> = listed.lines().collect();
        for (n, id) in asked.iter().enumerate() {
            if !listed.contains(format!("{id} {incoming}/{n}").as_str()) {
                return Err(format!("the commit {id} did not come"));
            }
        }
        let over = came
            .iter()
            .filter(|c| !there.contains(c.id.as_str()))
            .count();
        if over > 0 {
            left.push(over_the_limit());
        }
        let kept = came
            .iter()
            .filter(|c| there.contains(c.id.as_str()))
            .cloned();
        Ok((kept.collect(), left))
    };
    // The head is the one in the bundle: the sandbox may have moved on since it
    // was asked, or since the bundle was made.
    let written = fetch().and_then(|(mut came, left)| {
        if let Some(since) = since {
            came.extend(unmoved(&g, &came, since)?);
        }
        let tip = main_of(&came, &main);
        let tip = tip.ok_or_else(|| format!("the sandbox has no branch {branch}"))?;
        // Before the user can merge any of it: then its files are no longer told
        // from the project's own.
        let mut due = Ledger::load(ledger)?;
        due.look(&g, &came);
        due.store(ledger)?;
        let dest = write_main(&g, branch, &tip.id, place)?;
        let mut side = others(&g, &came, &tip.name, &place.side());
        for why in left {
            if !side.refused.contains(&why) {
                side.refused.push(why);
            }
        }
        Ok((dest, tip.id.clone(), side, due))
    });
    clear(&g, &incoming);
    let (dest, head, side, due) = written?;
    Ok(Fetched {
        elsewhere: (dest != review_ref(branch)).then(|| elsewhere(&dest, branch)),
        dest,
        head,
        pointers: names(&due.files),
        lfs_unread: due.unread.last().map(|u| u.why.clone()),
        lfs: due.files,
        others: side.new,
        refused: side.refused,
        tips: side.tips,
    })
}

/// Delete every ref under `prefix`, a thousand at a time in one transaction
/// each. Even after a stop: it is quick, and they are only in the way.
fn clear(g: &dyn Fn(&[&str]) -> Command, prefix: &str) {
    let saved = STOP.with(|s| s.borrow_mut().take());
    for _ in 0..1000 {
        let list = g(&[
            "for-each-ref",
            "--count=1000",
            "--format=delete %(refname)",
            prefix,
        ]);
        let Ok(list) = run(list, "") else { break };
        if list.is_empty() {
            break;
        }
        if run_with(
            g(&["update-ref", "--stdin"]),
            "",
            format!("{list}\n").into_bytes(),
        )
        .is_err()
        {
            break;
        }
    }
    STOP.with(|s| *s.borrow_mut() = saved);
}

/// A short name for `text` that is the same every time and no other's.
fn digest(text: &str) -> String {
    use sha2::{Digest, Sha256};
    let sum = Sha256::digest(text.as_bytes());
    sum.iter().take(8).map(|b| format!("{b:02x}")).collect()
}

/// Every ref that nanosandbox keeps in the project, each as `<name> <commit>`.
fn kept_refs(g: &dyn Fn(&[&str]) -> Command) -> Result<String, String> {
    let format = "--format=%(refname) %(objectname)";
    let list = g(&["for-each-ref", format, "refs/nanosb", "refs/nanosb-more"]);
    run_bytes_up_to(list, "its earlier refs", Vec::new(), REFS_MAX)
        .map(|t| String::from_utf8_lossy(&t).into_owned())
}

/// `name` as a disk may see it: letter case counts for nothing, nor do dots at the end
/// of a part of it (Windows).
fn fold(name: &str) -> String {
    let parts = name.split('/').map(|p| p.trim_end_matches('.'));
    let name = parts.collect::<Vec<_>>().join("/");
    name.to_uppercase().to_lowercase()
}

/// The names of refs that are taken, as a disk sees them ([`fold`]); and `a` can't be
/// beside `a/b`.
#[derive(Default)]
struct Taken {
    names: std::collections::HashMap<String, String>,
    folders: std::collections::HashSet<String>,
}

impl Taken {
    /// All of `kept` ([`kept_refs`]).
    fn by(kept: &str) -> Self {
        let mut taken = Self::default();
        for line in kept.lines() {
            taken.add(line.split(' ').next().unwrap_or_default());
        }
        taken
    }

    fn add(&mut self, name: &str) {
        let low = fold(name);
        let mut at = low.as_str();
        while let Some((folder, _)) = at.rsplit_once('/') {
            self.folders.insert(folder.to_string());
            at = folder;
        }
        self.names.insert(low, name.to_string());
    }

    /// Whether `name` can be there: free, or this very ref.
    fn allows(&self, name: &str) -> bool {
        let low = fold(name);
        let above = low
            .match_indices('/')
            .any(|(i, _)| self.names.contains_key(&low[..i]));
        !above
            && !self.folders.contains(&low)
            && self.names.get(&low).is_none_or(|known| known == name)
    }
}

/// Write the sandbox's `branch` to its ref, and to the record of `place`. Returns which:
/// [`review_ref`] where that is free, else one that no other sandbox can have
/// ([`Place::own_main`]); then the same at every save.
///
/// Only a name that means itself in a shell is taken ([`shell::is_plain`]): the agent can
/// choose the branch, and the user is told to `git merge` the ref.
///
/// It never writes over what another sandbox saved:
/// - the same branch name (also a fork's, which has the name of the sandbox it was made
///   of): the ref is this sandbox's only where it still is at the commit this one wrote
///   last. Without a record of that (a save by an earlier version) this one's commit has
///   to go on from what is there, and then nothing of that is lost;
/// - `Fix` for `fix`, one file on some disks, and `a` for `a/b`, a file where a folder has
///   to be: such a name is not taken ([`Taken`]);
/// - a name the disk refuses (`aux`): not there after the write;
/// - written by another sandbox's save between the look and the write: [`write_ref`]
///   keeps what it finds under another name, and git writes only over what that read.
fn write_main(
    g: &dyn Fn(&[&str]) -> Command,
    branch: &str,
    tip: &str,
    place: &mut Place,
) -> Result<String, String> {
    let kept = kept_refs(g)?;
    let taken = Taken::by(&kept);
    let at = |name: &str| {
        let mut all = kept.lines().filter_map(|l| l.split_once(' '));
        all.find(|(n, _)| *n == name).map(|(_, id)| id)
    };
    let own = place.own_main();
    let is_ours = |name: &str| {
        let Some(now) = at(name) else { return true };
        name == own
            || match &place.main {
                Some((known, id)) => known == name && id == now,
                None => {
                    !place.copied && run(g(&["merge-base", "--is-ancestor", now, tip]), "").is_ok()
                }
            }
    };
    let last = place.main.as_ref().map(|(name, _)| name.clone());
    let mut names: Vec<String> = last.into_iter().collect();
    if !place.copied {
        names.push(review_ref(branch));
    }
    names.push(own.clone());
    let mut why = "no ref of its own is free".to_string();
    let plain = |dest: &str| {
        let name = dest.strip_prefix("refs/nanosb/");
        name.is_some_and(shell::is_plain)
    };
    for dest in names {
        if !plain(&dest) || !taken.allows(&dest) || !is_ours(&dest) {
            continue;
        }
        match write_ref(g, &dest, tip) {
            Ok(_) if kept_refs(g)?.lines().any(|l| l == format!("{dest} {tip}")) => {
                place.main = Some((dest.clone(), tip.to_string()));
                place.store()?;
                return Ok(dest);
            }
            Ok(_) => why = format!("{dest} is not what was written"),
            Err(e) => why = e,
        }
    }
    Err(why)
}

/// Point `dest` at `tip`. Other work that was there (an earlier sandbox with
/// that name, or a rewritten branch) is kept as `<dest>-moved-<n>`.
fn write_ref(g: &dyn Fn(&[&str]) -> Command, dest: &str, tip: &str) -> Result<String, String> {
    let old = run(g(&["rev-parse", "-q", "--verify", dest]), "").ok();
    if let Some(old) = old.as_deref().filter(|o| *o != tip) {
        let forward = run(g(&["merge-base", "--is-ancestor", old, tip]), "").is_ok();
        if !forward {
            let free = (1..100_000)
                .map(|n| format!("{dest}-moved-{n}"))
                .find(|r| run(g(&["rev-parse", "-q", "--verify", r]), "").is_err())
                .ok_or("no free ref for the earlier work")?;
            run(g(&["update-ref", &free, old, ""]), "keep the earlier work")?;
        }
    }
    let was = old.unwrap_or_default();
    run(g(&["update-ref", dest, tip, &was]), "write its ref")
}

/// The most of a list of refs read at once: some hundred thousand.
const REFS_MAX: u64 = 64 << 20;

fn over_the_limit() -> String {
    format!(
        "its refs beyond the first {MORE_MAX}, which no save takes (merge or delete branches there)"
    )
}

/// The most other refs of a sandbox kept at once; the rest stay unsaved.
const MORE_MAX: usize = 1000;

/// The sandbox's other work that came, besides `main`: its other branches, its tags, a
/// detached HEAD, stashes and other worktrees.
#[derive(Debug, Default)]
struct Side {
    /// The refs written for it now.
    new: Vec<String>,
    /// What could not be kept: names git refuses, the refs over the limit, whatever git
    /// failed to say (nobody knows then that the project has it).
    refused: Vec<String>,
    /// Where all of it is, and at which commit, also what an earlier save brought: the
    /// project has to have these for as long as the sandbox counts as saved.
    tips: Vec<(String, String)>,
}

/// Keep what is the sandbox's own of `came` under `more`, a folder no other sandbox has
/// ([`Place::side`]): `<more>/branch/<name>`, `<more>/stash-<n>`, …. All that no branch or
/// tag of the project has, nor the sandbox's own branch: what another sandbox's refs have
/// goes with that one's. At most [`MORE_MAX`] refs.
fn others(g: &dyn Fn(&[&str]) -> Command, came: &[Came], main: &str, more: &str) -> Side {
    use std::collections::{HashMap, HashSet};
    let mut side = Side::default();
    let theirs = [
        "for-each-ref",
        "--format=%(objectname)",
        "refs/heads",
        "refs/tags",
    ];
    let theirs = run_bytes_up_to(g(&theirs), "", Vec::new(), REFS_MAX)
        .map(|t| String::from_utf8_lossy(&t).into_owned());
    let kept = kept_refs(g);
    let (Ok(theirs), Ok(kept)) = (theirs, kept) else {
        side.refused
            .push("its other refs, which could not be compared with the project's".to_string());
        return side;
    };
    let theirs: HashSet<&str> = theirs.lines().collect();
    let folder = format!("{more}/");
    let existing: HashMap<&str, &str> = kept
        .lines()
        .filter(|l| l.starts_with(&folder))
        .filter_map(|l| l.split_once(' '))
        .collect();
    let by_id: HashMap<&str, &str> = existing.iter().map(|(name, id)| (*id, *name)).collect();
    let mut todo: Vec<(&str, String)> = Vec::new();
    for c in came.iter().filter(|c| c.name != main) {
        let what = match c.name.strip_prefix("refs/").and_then(|n| n.split_once('/')) {
            Some(("heads", b)) => format!("branch/{b}"),
            Some(("tags", t)) => format!("tag/{t}"),
            Some((_, x)) => x.to_string(),
            None => continue,
        };
        if let Some(at) = by_id.get(c.id.as_str()) {
            side.tips.push((at.to_string(), c.id.clone()));
        } else if !theirs.contains(c.id.as_str()) {
            // (Most tags came from the project.)
            todo.push((&c.id, what));
        }
    }
    if todo.len() > MORE_MAX {
        todo.truncate(MORE_MAX);
        side.refused.push(over_the_limit());
    }
    // Whether any of these has it: once per commit, whatever the number of refs on it.
    let users = ["--branches", "--tags"];
    let ours = format!("--glob={more}/*");
    let lacks = |id: &str, refs: &[&str]| {
        let mut args = vec!["rev-list", "-1", id, "--not"];
        args.extend(refs);
        run(g(&args), "").map(|o| !o.is_empty()).ok()
    };
    let at = came.iter().filter(|c| c.name == main);
    let known: Vec<&str> = users.into_iter().chain(at.map(|c| c.id.as_str())).collect();
    let all: Vec<&str> = known.iter().copied().chain([ours.as_str()]).collect();
    let mut own: HashMap<&str, Option<bool>> = HashMap::new();
    let mut taken = Taken::by(&kept);
    let mut writes: Vec<(String, &str, String)> = Vec::new();
    // To point `name` at `id`. Earlier work there that this does not go on from is kept
    // as `<name>-moved-<n>`.
    let point = |taken: &mut Taken, name: &str, id: &str| {
        let mut tx = String::new();
        if let Some(old) = existing.get(name).filter(|old| **old != id) {
            if run(g(&["merge-base", "--is-ancestor", old, id]), "").is_err() {
                let mut free = (1..).map(|n| format!("{name}-moved-{n}"));
                let free = free.find(|n| !taken.names.contains_key(&fold(n)) && taken.allows(n));
                let free = free.unwrap_or_default();
                taken.add(&free);
                tx.push_str(&format!("create {free} {old}\n"));
            }
        }
        taken.add(name);
        tx + &format!("update {name} {id}\n")
    };
    // Where work goes whose name another ref is in the way of, or the disk refuses: the
    // same for each save, which goes on there.
    let plain = |what: &str| format!("{more}/as-{}", digest(what));
    let mut whats: HashMap<String, String> = HashMap::new();
    for (id, what) in todo {
        if stopped() {
            side.refused.push(what);
            continue;
        }
        match *own.entry(id).or_insert_with(|| lacks(id, &all)) {
            Some(true) => {}
            // In the history of something the project has: of the sandbox's branch or the
            // user's own, or of an earlier save of this sandbox, which has to stay then.
            Some(false) => {
                let holder = ["for-each-ref", "--count=1", "--format=%(refname)"];
                let holder = [&holder[..], &["--contains", id, more]].concat();
                match lacks(id, &known).map(|lacks| lacks.then(|| run(g(&holder), ""))) {
                    Some(Some(Ok(at))) if !at.is_empty() => side.tips.push((at, id.to_string())),
                    Some(None) => {}
                    _ => side
                        .refused
                        .push(format!("{what}, which git could not read")),
                }
                continue;
            }
            None => {
                side.refused
                    .push(format!("{what}, which git could not read"));
                continue;
            }
        }
        let mut name = format!("{more}/{what}");
        // (Plain too: a user may copy it out of a message.)
        if !taken.allows(&name) || !shell::is_plain(&what) {
            name = plain(&what);
        }
        let tx = point(&mut taken, &name, id);
        whats.insert(name.clone(), what);
        writes.push((name, id, tx));
    }
    let write = |tx: String| run_with(g(&["update-ref", "--stdin"]), "", tx.into_bytes());
    let there = || kept_refs(g).unwrap_or_default();
    let holds = |all: &str, name: &str, id: &str| {
        let line = format!("{name} {id}");
        all.lines().any(|l| l == line)
    };
    if !writes.is_empty() && write(writes.iter().map(|w| w.2.as_str()).collect()).is_err() {
        // One that can't be there (`a` beside `a/b`, a name the disk refuses) must not
        // cost the others.
        for (_, _, tx) in &writes {
            let _ = write(tx.clone());
        }
    }
    let mut now = there();
    for (name, id, _) in &mut writes {
        if holds(&now, name, id) {
            continue;
        }
        let other = plain(&whats[name.as_str()]);
        if other != *name && taken.allows(&other) {
            let _ = write(point(&mut taken, &other, id));
            whats.insert(other.clone(), whats[name.as_str()].clone());
            *name = other;
        }
    }
    if !writes.is_empty() {
        now = there();
    }
    for (name, id, _) in writes {
        if !holds(&now, &name, id) {
            side.refused.push(whats[&name].clone());
            continue;
        }
        side.tips.push((name.clone(), id.to_string()));
        side.new.push(name);
    }
    side
}

/// Whether git takes `name` as a ref (as `git check-ref-format` does, for
/// what a guest can name).
fn ref_name_ok(name: &str) -> bool {
    !name.is_empty()
        && !name.ends_with('/')
        && !name.ends_with('.')
        && !name.contains("..")
        && !name.contains("//")
        && !name.contains("@{")
        && name != "@"
        && name
            .chars()
            .all(|c| !c.is_control() && !" ~^:?*[\\".contains(c) && c != '\u{7f}')
        && name
            .split('/')
            .all(|p| !p.is_empty() && !p.starts_with('.') && !p.ends_with(".lock"))
}

/// What came of a fetch.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct Fetched {
    /// The ref written.
    pub dest: String,
    /// What to say where `dest` is not the ref that the branch's name suggests.
    pub elsewhere: Option<String>,
    /// The commit it is at: the sandbox's branch as the bundle had it.
    pub head: String,
    /// The files in Git LFS that the branch changed: a bundle has only their
    /// pointers.
    pub pointers: Vec<String>,
    /// What their pointers say, and those of earlier fetches whose contents are
    /// still to come.
    pub lfs: Vec<LfsFile>,
    /// Why the files in Git LFS could not be found: then their contents count
    /// as left in the sandbox.
    pub lfs_unread: Option<String>,
    /// The refs of the sandbox's other work (see [`others`]).
    pub others: Vec<String>,
    /// Its other work that has no ref now (see [`others`]): only the sandbox
    /// has it.
    pub refused: Vec<String>,
    /// All its other work, whatever save brought it (see [`Side::tips`]).
    pub tips: Vec<(String, String)>,
}

impl Fetched {
    /// What the user has to know of it.
    pub fn note(&self) -> Option<String> {
        let few = |all: &[String]| {
            let more = match all.len() {
                n if n > 3 => format!(" and {} more", n - 3),
                _ => String::new(),
            };
            format!("{}{more}", all[..all.len().min(3)].join(", "))
        };
        let mut notes = Vec::new();
        notes.extend(self.elsewhere.clone());
        if !self.others.is_empty() {
            let all = match self.others.len() {
                n if n > 3 => {
                    let at = self.others[0]
                        .splitn(4, '/')
                        .take(3)
                        .collect::<Vec<_>>()
                        .join("/");
                    format!(" (`git for-each-ref {at}` lists all {n})")
                }
                _ => String::new(),
            };
            notes.push(format!(
                "The sandbox's work beside its branch was saved as {}{all}.",
                few(&self.others)
            ));
        }
        if let Some(why) = self.unsaved() {
            notes.push(format!("{why}."));
        }
        if !self.pointers.is_empty() {
            notes.push(format!(
                "{}: only the pointer (Git LFS) came to {}, without the content, which the sandbox does not have either.",
                few(&self.pointers),
                self.dest
            ));
        }
        (!notes.is_empty()).then(|| notes.join(" "))
    }

    /// What only the sandbox has after this fetch: work no ref could take.
    pub fn unsaved(&self) -> Option<String> {
        let mut out = Vec::new();
        if !self.refused.is_empty() {
            out.push(format!(
                "Work of the sandbox under names git can't take as refs stayed in it: {} (rename or merge those branches there, then save again)",
                self.refused.join(", ")
            ));
        }
        if let Some(why) = &self.lfs_unread {
            out.push(format!(
                "its files in Git LFS could not be found ({why}): their contents stayed in it (`git lfs push` there brings them to your server)"
            ));
        }
        (!out.is_empty()).then(|| out.join("; "))
    }

    /// What [`take_lfs`] left out: what the sandbox has not either goes to
    /// [`Fetched::pointers`]; returns what only the sandbox has.
    pub fn left_lfs(&mut self, left: LfsLeft) -> Option<String> {
        self.pointers = names(&left.missing);
        let mut out = Vec::new();
        if !left.over.is_empty() {
            out.push(format!(
                "{}: their contents in Git LFS stayed in the sandbox, over the {} GB taken at once. Push them from there (`git lfs push`).",
                names(&left.over).join(", "),
                LFS_TOTAL_MAX >> 30
            ));
        }
        if !left.kept.is_empty() {
            out.push(format!(
                "{}: their contents in Git LFS could not be brought and stayed in the sandbox",
                names(&left.kept).join(", ")
            ));
        }
        (!out.is_empty()).then(|| out.join(" "))
    }
}

/// A file in Git LFS: its path, and the content's SHA-256 and size.
pub(super) type LfsFile = (String, String, u64);

pub(super) fn names(files: &[LfsFile]) -> Vec<String> {
    files.iter().map(|f| f.0.clone()).collect()
}

/// The contents in Git LFS that the project's store is still to get, kept with the
/// sandbox until it has them. What a sandbox's commits changed can be told from the
/// project's own files only until the user merges them.
#[derive(Debug, Default, serde::Serialize, serde::Deserialize)]
pub(super) struct Ledger {
    pub files: Vec<LfsFile>,
    /// Commits whose files could not be looked at yet.
    #[serde(default)]
    unread: Vec<Unread>,
}

/// The commits up to `tips` and not in `base`.
#[derive(Debug, serde::Serialize, serde::Deserialize)]
struct Unread {
    tips: Vec<String>,
    base: Vec<String>,
    why: String,
}

/// Those of `ids` that the repository still has.
fn existing_of(g: &dyn Fn(&[&str]) -> Command, ids: &[String]) -> Result<Vec<String>, String> {
    let input: String = ids.iter().map(|id| format!("{id}\n")).collect();
    let ask = g(&["cat-file", "--batch-check=%(objectname)"]);
    let out = run_bytes_up_to(ask, "commits it saw", input.into_bytes(), REFS_MAX)?;
    let out = String::from_utf8_lossy(&out);
    // (`<id> missing` else.)
    let there: std::collections::HashSet<&str> = out.lines().collect();
    Ok(ids
        .iter()
        .filter(|id| there.contains(id.as_str()))
        .cloned()
        .collect())
}

impl Ledger {
    /// None is an empty one; one that can't be read is an error, as nobody knows what
    /// it said.
    fn load(file: Option<&Path>) -> Result<Self, String> {
        let Some(file) = file else {
            return Ok(Self::default());
        };
        let text = match std::fs::read(file) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Self::default()),
            text => text.map_err(|e| e.to_string()),
        };
        text.and_then(|t| serde_json::from_slice(&t).map_err(|e| e.to_string()))
            .map_err(|e| format!("{}: {e}", file.display()))
    }

    fn store(&self, file: Option<&Path>) -> Result<(), String> {
        let Some(file) = file else { return Ok(()) };
        let write = || -> std::io::Result<()> {
            if self.files.is_empty() && self.unread.is_empty() {
                return match std::fs::remove_file(file) {
                    Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
                    _ => Ok(()),
                };
            }
            write_whole(file, &serde_json::to_vec(self)?)
        };
        write().map_err(|e| format!("{}: {e}", file.display()))
    }

    /// Add what `came`, and what could not be looked at before.
    fn look(&mut self, g: &dyn Fn(&[&str]) -> Command, came: &[Came]) {
        let mut found = Vec::new();
        for mut u in std::mem::take(&mut self.unread) {
            // What git deleted since is on no ref of the project's, and the sandbox has it
            // no more either: it would have come again. Nobody can look at that.
            match (existing_of(g, &u.tips), existing_of(g, &u.base)) {
                (Ok(tips), Ok(base)) => (u.tips, u.base) = (tips, base),
                (Err(why), _) | (_, Err(why)) => {
                    u.why = why;
                    self.unread.push(u);
                    continue;
                }
            }
            if u.tips.is_empty() {
                continue;
            }
            let mut revs: String = u.tips.iter().map(|t| format!("{t}\n")).collect();
            revs.extend(u.base.iter().map(|b| format!("^{b}\n")));
            match pointers(g, &["--stdin"], &revs) {
                Ok(files) => found.extend(files),
                Err(why) => {
                    u.why = why;
                    self.unread.push(u);
                }
            }
        }
        let mut tips: Vec<String> = came.iter().map(|c| c.id.clone()).collect();
        tips.sort();
        tips.dedup();
        let revs: String = tips.iter().map(|t| format!("{t}\n")).collect();
        let new = ["--stdin", "--not", "--branches", "--tags"];
        match pointers(g, &new, &revs) {
            Ok(files) => found.extend(files),
            Err(why) => {
                // Without it (git failed again) all of their history is looked at.
                let mut boundary = vec!["rev-list", "--boundary"];
                boundary.extend(new);
                let asked = run_bytes_up_to(g(&boundary), "", revs.into_bytes(), REFS_MAX);
                let base: Vec<String> = String::from_utf8_lossy(&asked.unwrap_or_default())
                    .lines()
                    .filter_map(|l| l.strip_prefix('-').map(str::to_string))
                    .collect();
                // One entry for as long as the project has the same.
                match self.unread.iter_mut().find(|u| u.base == base) {
                    Some(u) => {
                        u.tips.extend(tips);
                        u.tips.sort();
                        u.tips.dedup();
                    }
                    None => self.unread.push(Unread { tips, base, why }),
                }
            }
        }
        for f in found {
            if self.files.iter().all(|had| had.1 != f.1) {
                self.files.push(f);
            }
        }
    }

    /// Only `files` are still to come.
    pub fn keep(file: Option<&Path>, files: Vec<LfsFile>) -> Result<(), String> {
        let mut ledger = Self::load(file)?;
        ledger.files = files;
        ledger.store(file)
    }
}

/// The largest file read as a pointer to Git LFS.
const POINTER_MAX: u64 = 1024;

/// What the pointers among `objects` (id and path) say. First their sizes, a few
/// thousand at a time; then only what is small enough to be a pointer, a few hundred
/// at a time.
fn lfs_files_of(
    git: &dyn Fn() -> Command,
    objects: &[(&str, &str)],
) -> Result<Vec<LfsFile>, String> {
    let mut small: Vec<(&str, &str)> = Vec::new();
    for chunk in objects.chunks(2000) {
        let input: String = chunk.iter().map(|(id, _)| format!("{id}\n")).collect();
        let mut c = git();
        c.args(["cat-file", "--batch-check"]);
        let out = run_with(c, "the sizes of its files", input.into_bytes())?;
        let lines: Vec<&str> = out.lines().collect();
        if lines.len() != chunk.len() {
            return Err("the sizes of its files could not be read one by one".into());
        }
        for ((id, path), line) in chunk.iter().zip(lines) {
            // `<id> blob <size>`; a folder is a `tree`.
            let mut words = line.split(' ').skip(1);
            let (kind, size) = (words.next(), words.next());
            if kind == Some("missing") {
                return Err(format!("{path} is missing"));
            }
            // A pointer is over 100 bytes: its version line and the hash.
            let size = size.and_then(|n| n.parse::<u64>().ok());
            if kind == Some("blob") && size.is_some_and(|n| (100..=POINTER_MAX).contains(&n)) {
                small.push((id, path));
            }
        }
    }
    let mut out = Vec::new();
    for chunk in small.chunks(500) {
        let input: String = chunk.iter().map(|(id, _)| format!("{id}\n")).collect();
        let mut c = git();
        c.args(["cat-file", "--batch"]);
        let text = run_bytes(c, "its pointers to Git LFS", input.into_bytes())?;
        let mut at = 0usize;
        for (_, path) in chunk {
            let Some(end) = text[at..].iter().position(|b| *b == b'\n') else {
                return Err("git's answer ended early".into());
            };
            let head = String::from_utf8_lossy(&text[at..at + end]).into_owned();
            at += end + 1;
            let size: usize = head
                .rsplit(' ')
                .next()
                .and_then(|n| n.parse().ok())
                .unwrap_or(0);
            let body = text.get(at..at + size).unwrap_or_default();
            at = (at + size + 1).min(text.len());
            let body = String::from_utf8_lossy(body);
            let field = |name: &str| {
                body.lines()
                    .find_map(|l| l.strip_prefix(name))
                    .map(str::to_string)
            };
            let oid = field("oid sha256:").filter(|o| {
                o.len() == 64
                    && o.bytes()
                        .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
            });
            let version = body.starts_with("version https://git-lfs.github.com/spec/v1");
            if let (true, Some(oid), Some(Ok(size))) =
                (version, oid, field("size ").map(|s| s.parse()))
            {
                out.push((path.to_string(), oid, size));
            }
        }
    }
    Ok(out)
}

/// The most taken of contents in Git LFS in one fetch, all files together, as
/// on macOS and Linux.
pub(super) const LFS_TOTAL_MAX: u64 = 64 << 30;

/// What a fetch of contents in Git LFS left out.
#[derive(Debug, Default, PartialEq, Eq)]
pub(super) struct LfsLeft {
    /// Not there, or not what the pointer says.
    pub missing: Vec<LfsFile>,
    /// As `missing`, but the sandbox has them, or nobody could look.
    pub kept: Vec<LfsFile>,
    /// Over [`LFS_TOTAL_MAX`] for all of them together.
    pub over: Vec<LfsFile>,
}

/// How a long copy is followed and ended: `stop` ends it at the next piece,
/// `moved` counts the bytes copied.
#[derive(Debug, Default)]
pub(super) struct Progress {
    pub stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
    pub moved: std::sync::Arc<std::sync::atomic::AtomicU64>,
}

/// Put the contents of `files` that the guest left in `from` (named by their
/// SHA-256) into the LFS store of the repository `git` runs in, each checked
/// while it is copied, never read whole.
pub(super) fn take_lfs(
    git: &dyn Fn() -> Command,
    from: &Path,
    private: &Path,
    files: &[LfsFile],
    max: u64,
    progress: &Progress,
) -> LfsLeft {
    let ask = |args: &[&str]| {
        let mut c = git();
        c.args(args);
        run(c, "").ok().filter(|s| !s.is_empty())
    };
    let mut left = LfsLeft::default();
    let Some(common) = ask(&["rev-parse", "--path-format=absolute", "--git-common-dir"]) else {
        left.missing = files.to_vec();
        return left;
    };
    let common = Path::new(&common).to_path_buf();
    let store = match ask(&["config", "--type=path", "--get", "lfs.storage"]) {
        Some(set) => common.join(set),
        None => common.join("lfs"),
    };
    let dir = Dir::open(from).ok();
    let mut total = 0u64;
    for file in files {
        let (_, oid, size) = file;
        let to = store
            .join("objects")
            .join(&oid[..2])
            .join(&oid[2..4])
            .join(oid);
        if std::fs::metadata(&to).is_ok_and(|m| m.len() == *size) {
            continue;
        }
        if total.saturating_add(*size) > max {
            left.over.push(file.clone());
            continue;
        }
        total += size;
        let tmp = private.join(format!("lfs-{oid}"));
        let _ = std::fs::remove_file(&tmp);
        let good = dir
            .as_ref()
            .is_some_and(|d| copy_checked(d, oid, *size, &tmp, progress).is_ok());
        let placed = good
            && to
                .parent()
                .is_some_and(|d| std::fs::create_dir_all(d).is_ok())
            && std::fs::rename(&tmp, &to).is_ok();
        let _ = std::fs::remove_file(&tmp);
        if !placed {
            left.missing.push(file.clone());
        }
    }
    left
}

/// Copy the file `oid` of `dir`, which must be `size` bytes whose SHA-256 is
/// `oid`, to the new file `to`, hashing it on the way.
fn copy_checked(
    dir: &Dir,
    oid: &str,
    size: u64,
    to: &Path,
    progress: &Progress,
) -> std::io::Result<()> {
    use sha2::{Digest, Sha256};
    use std::io::{Read, Write};
    use std::sync::atomic::Ordering;
    let wrong = |what: &str| std::io::Error::other(what.to_string());
    let from = dir.file(oid)?;
    if from.metadata()?.len() != size {
        return Err(wrong("not the size the pointer says"));
    }
    let mut out = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(to)?;
    let mut input = from.take(size + 1);
    let mut sum = Sha256::new();
    let mut buf = vec![0u8; 1 << 20];
    let mut seen = 0u64;
    loop {
        if progress.stop.load(Ordering::SeqCst) {
            return Err(wrong("stopped"));
        }
        let n = input.read(&mut buf)?;
        if n == 0 {
            break;
        }
        seen += n as u64;
        if seen > size {
            return Err(wrong("larger than the pointer says"));
        }
        sum.update(&buf[..n]);
        out.write_all(&buf[..n])?;
        progress.moved.fetch_add(n as u64, Ordering::SeqCst);
    }
    let hex: String = sum.finalize().iter().map(|b| format!("{b:02x}")).collect();
    if seen != size || hex != oid {
        return Err(wrong("not the content the pointer names"));
    }
    out.sync_all()
}

/// The files in Git LFS in any commit of `revs` (or of those `input` names, with
/// `--stdin`), also one that a later commit changed again: its content is work too.
/// `Err` when that could not be found out (then the save is complete but for their
/// contents, which count as left).
fn pointers(
    g: &dyn Fn(&[&str]) -> Command,
    revs: &[&str],
    input: &str,
) -> Result<Vec<LfsFile>, String> {
    // Whatever the attributes say (they may come from elsewhere, or a file stay a
    // pointer after an untrack): everything small enough to be one is read.
    let small = format!("--filter=blob:limit={}", POINTER_MAX + 1);
    let mut args = vec!["rev-list", "--objects", &small];
    args.extend(revs);
    let input = input.as_bytes().to_vec();
    let listed = run_bytes_up_to(g(&args), "its changed files", input, CHANGED_MAX)?;
    let listed = String::from_utf8_lossy(&listed);
    // `<id> <path>`; a commit has no path.
    let objects: Vec<(&str, &str)> = listed
        .lines()
        .filter_map(|l| l.split_once(' '))
        .filter(|(_, path)| !path.is_empty())
        .collect();
    if objects.len() > OBJECTS_MAX {
        return Err(format!("it has more than {OBJECTS_MAX} new files"));
    }
    lfs_files_of(&|| g(&[]), &objects)
}

/// The most new files and folders looked at for pointers.
const OBJECTS_MAX: usize = 1_000_000;

/// The most of their list read at once.
const CHANGED_MAX: u64 = 256 << 20;

/// Give `repo` 20,000 tags, each at a commit of its own on its HEAD, as releases are: the
/// same in every clone of it. In the packed form: a file for each would take longer than
/// all the rest. `git`: the program; `scratch`: a folder for a file.
#[cfg(test)]
pub(super) fn many_tags(git: &dyn Fn() -> Command, repo: &Path, scratch: &Path) {
    let git = |args: &[&str]| {
        let mut c = git();
        c.arg("-C").arg(repo).args(args);
        c
    };
    let head = run(git(&["rev-parse", "main"]), "").unwrap();
    let commits: String = (0..20_000)
        .map(|i| {
            format!(
                "commit refs/tags/last\nmark :{}\ncommitter t <t@t> {} +0000\ndata 1\nx\nfrom {head}\n\n",
                i + 1,
                1_700_000_000 + i
            )
        })
        .collect();
    let marks = scratch.join("marks");
    let mut import = git(&["fast-import", "--quiet", "--force"]);
    import.arg(format!("--export-marks={}", marks.display()));
    run_with(import, "", commits.into_bytes()).unwrap();
    let list = git(&["for-each-ref", "--format=%(objectname) %(refname)"]);
    let mut refs = run(list, "").unwrap();
    for line in std::fs::read_to_string(&marks).unwrap().lines() {
        let (mark, id) = line[1..].split_once(' ').unwrap();
        refs.push_str(&format!("\n{id} refs/tags/release-{mark}"));
    }
    std::fs::write(repo.join(".git/packed-refs"), refs + "\n").unwrap();
    let list = run_refs(git(&["for-each-ref", "refs/tags"]), "").unwrap();
    assert!(list.lines().count() > 20_000);
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `git` in `dir` with the Git LFS filter off: the tests write pointer
    /// files by hand, and a machine where `git lfs install` ran (CI runners)
    /// would otherwise try to download their made-up objects on a checkout.
    fn git_in(dir: &Path, args: &[&str]) -> String {
        let mut c = Command::new("git");
        c.args(["-c", "user.name=t", "-c", "user.email=t@t"])
            .args(["-c", "filter.lfs.process=", "-c", "filter.lfs.smudge="])
            .args(["-c", "filter.lfs.clean=", "-c", "filter.lfs.required=false"])
            .args(args)
            .current_dir(dir);
        run(c, &args.join(" ")).unwrap()
    }

    /// A project, a guest's clone of it on `nanosb/x`, and the shared folder.
    fn case() -> (tempfile::TempDir, PathBuf, PathBuf, PathBuf) {
        let tmp = tempfile::tempdir().unwrap();
        let (src, guest) = (tmp.path().join("src"), tmp.path().join("guest"));
        let shared = tmp.path().join("ws");
        std::fs::create_dir(&src).unwrap();
        std::fs::create_dir(&shared).unwrap();
        git_in(&src, &["init", "-q", "-b", "main"]);
        git_in(&src, &["commit", "-q", "--allow-empty", "-m", "init"]);
        let from = src.display().to_string();
        git_in(tmp.path(), &["clone", "-q", &from, "guest"]);
        git_in(&guest, &["checkout", "-q", "-b", "nanosb/x"]);
        (tmp, src, guest, shared)
    }

    fn bundle(guest: &Path, shared: &Path, message: &str) -> String {
        std::fs::write(guest.join("f"), message).unwrap();
        git_in(guest, &["add", "f"]);
        git_in(guest, &["commit", "-qm", message]);
        git_in(guest, &["tag", "-f", "guests"]);
        let out = shared.join("out.bundle").display().to_string();
        let r = "refs/heads/nanosb/x";
        git_in(guest, &["bundle", "create", "-q", &out, r]);
        git_in(guest, &["rev-parse", "HEAD"])
    }

    /// The sandbox's, whose folder is beside `shared`.
    fn place(shared: &Path) -> Place {
        let sandbox = shared.with_file_name("sandbox");
        std::fs::create_dir_all(&sandbox).unwrap();
        Place::of(Some(&sandbox), shared, "nanosb/x").unwrap()
    }

    fn fetch(src: &Path, shared: &Path) -> Result<String, String> {
        let git = || {
            let mut c = Command::new("git");
            c.arg("-C").arg(src);
            c
        };
        let private = shared.with_file_name("private");
        let done = fetch_bundle(
            &git,
            shared,
            Some("out.bundle"),
            &private,
            "nanosb/x",
            &mut place(shared),
            None,
            None,
        )?;
        assert_eq!((done.pointers.len(), done.note()), (0, None));
        Ok(done.dest)
    }

    /// A sandbox with no branch of its own in its config: every start names one
    /// anew, while the guest keeps its clone on that of its first start. Its
    /// work is saved under that name, start after start.
    #[test]
    fn a_later_start_saves_the_branch_of_the_first() {
        let (_tmp, src, guest, shared) = case();
        git_in(&guest, &["checkout", "-q", "-b", "nanosb/0a1b2c3d"]);
        git_in(&guest, &["branch", "-D", "nanosb/x"]);
        let heads = || {
            let format = format!("--format={HEADS_FORMAT}");
            git_in(&guest, &["for-each-ref", &format, "refs/heads"])
        };
        let named = |wanted: &str| sandbox_branch(&heads(), wanted).map(|(name, _)| name);
        let kept = Some("nanosb/0a1b2c3d".to_string());
        assert_eq!(named("nanosb/0a1b2c3d"), kept);
        assert_eq!(named("nanosb/ffffffff"), kept);
        let head = git_in(&guest, &["rev-parse", "HEAD"]);
        assert_eq!(sandbox_branch(&heads(), "nanosb/ffffffff").unwrap().1, head);
        // Also while the agent is on a branch of its own.
        git_in(&guest, &["checkout", "-q", "-b", "a-feature"]);
        assert_eq!(named("nanosb/ffffffff"), kept);
        assert_eq!(named("a-feature").as_deref(), Some("a-feature"));

        std::fs::write(guest.join("f"), "work").unwrap();
        git_in(&guest, &["checkout", "-q", "nanosb/0a1b2c3d"]);
        git_in(&guest, &["add", "f"]);
        git_in(&guest, &["commit", "-qm", "work"]);
        let out = shared.join("out.bundle").display().to_string();
        git_in(&guest, &["bundle", "create", "-q", &out, "--branches"]);
        let git = || {
            let mut c = Command::new("git");
            c.arg("-C").arg(&src);
            c
        };
        let branch = named("nanosb/ffffffff").unwrap();
        let private = shared.with_file_name("private");
        let done = fetch_bundle(
            &git,
            &shared,
            Some("out.bundle"),
            &private,
            &branch,
            &mut place(&shared),
            None,
            None,
        )
        .unwrap();
        assert_eq!(done.dest, "refs/nanosb/0a1b2c3d");
        let tip = git_in(&guest, &["rev-parse", "HEAD"]);
        assert_eq!(git_in(&src, &["rev-parse", &done.dest]), tip);

        // The agent renamed it: the one it is on; and none is none.
        git_in(&guest, &["branch", "-m", "nanosb/0a1b2c3d", "renamed"]);
        assert_eq!(named("nanosb/ffffffff").as_deref(), Some("renamed"));
        assert_eq!(sandbox_branch("", "nanosb/ffffffff"), None);
    }

    /// The content of a file in Git LFS is not in the bundle: the user is told
    /// of each one that the sandbox changed. One the project has already is not
    /// the sandbox's.
    #[test]
    fn files_in_git_lfs_are_named() {
        let (_t, src, guest, shared) = case();
        let oid = "a".repeat(64);
        let text =
            format!("version https://git-lfs.github.com/spec/v1\noid sha256:{oid}\nsize 1\n");
        let text = text.as_str();
        std::fs::write(src.join("theirs.bin"), text).unwrap();
        std::fs::write(src.join(".gitattributes"), "*.bin filter=lfs -text\n").unwrap();
        git_in(&src, &["add", "."]);
        git_in(&src, &["commit", "-qm", "theirs"]);
        git_in(&guest, &["pull", "-q", "origin", "main"]);
        std::fs::create_dir(guest.join("a b")).unwrap();
        std::fs::write(guest.join("copy.bin"), text).unwrap();
        let oid = "b".repeat(64);
        let text = text.replace(&"a".repeat(64), &oid);
        std::fs::write(guest.join("a b/new.bin"), text).unwrap();
        git_in(&guest, &["add", "."]);
        bundle(&guest, &shared, "one");
        let git = || {
            let mut c = Command::new("git");
            c.arg("-C").arg(&src);
            c
        };
        let private = shared.with_file_name("private");
        let done = fetch_bundle(
            &git,
            &shared,
            Some("out.bundle"),
            &private,
            "nanosb/x",
            &mut place(&shared),
            None,
            None,
        )
        .unwrap();
        assert_eq!(done.pointers, ["a b/new.bin"]);
        let note = done.note().unwrap();
        assert!(note.starts_with("a b/new.bin: only the pointer"), "{note}");
        let files = done.lfs.clone();
        assert_eq!(files, [("a b/new.bin".to_string(), oid.clone(), 1)]);
        assert_eq!(done.lfs, files);
    }

    #[test]
    fn only_the_review_ref_is_written() {
        let (_t, src, guest, shared) = case();
        git_in(&src, &["branch", "nanosb/x"]);
        let users = git_in(&src, &["rev-parse", "refs/heads/nanosb/x"]);
        let one = bundle(&guest, &shared, "one");
        assert_eq!(fetch(&src, &shared).unwrap(), "refs/nanosb/x");
        assert_eq!(git_in(&src, &["rev-parse", "refs/nanosb/x"]), one);
        assert_eq!(git_in(&src, &["rev-parse", "refs/heads/nanosb/x"]), users);
        // Forward, then rewritten.
        let two = bundle(&guest, &shared, "two");
        fetch(&src, &shared).unwrap();
        git_in(&guest, &["reset", "-q", "--hard", &one]);
        let other = bundle(&guest, &shared, "other");
        fetch(&src, &shared).unwrap();
        assert_eq!(git_in(&src, &["rev-parse", "refs/nanosb/x"]), other);
        assert_eq!(git_in(&src, &["rev-parse", "refs/nanosb/x-moved-1"]), two);
        let refs = git_in(&src, &["for-each-ref", "--format=%(refname)"]);
        assert_eq!(
            refs.lines().collect::<Vec<_>>(),
            [
                "refs/heads/main",
                "refs/heads/nanosb/x",
                "refs/nanosb/x",
                "refs/nanosb/x-moved-1"
            ]
        );
        assert!(!src.join(".git/FETCH_HEAD").exists());
    }

    /// A project whose history is cut off (`git clone --depth`) stays as it is.
    #[test]
    fn a_shallow_project_stays_whole() {
        let (tmp, full, _, shared) = case();
        for n in ["1", "2"] {
            git_in(&full, &["commit", "-q", "--allow-empty", "-m", n]);
        }
        let url = |of: &Path| format!("file://{}", of.display());
        git_in(
            tmp.path(),
            &["clone", "-q", "--depth=1", &url(&full), "cut"],
        );
        let src = tmp.path().join("cut");
        git_in(
            tmp.path(),
            &["clone", "-q", "--depth=1", &url(&src), "guest2"],
        );
        let guest = tmp.path().join("guest2");
        git_in(&guest, &["checkout", "-q", "-b", "nanosb/x"]);
        bundle(&guest, &shared, "one");
        let out = shared.join("out.bundle").display().to_string();
        let r = "refs/heads/nanosb/x";
        git_in(
            &guest,
            &["bundle", "create", "-q", &out, r, "^refs/heads/main"],
        );
        let shallow = std::fs::read(src.join(".git/shallow")).unwrap();
        fetch(&src, &shared).unwrap();
        assert_eq!(std::fs::read(src.join(".git/shallow")).unwrap(), shallow);
        assert_eq!(git_in(&src, &["rev-list", "--count", "refs/nanosb/x"]), "2");
        git_in(&src, &["fsck", "--strict"]);
    }

    /// What the guest left of contents in Git LFS goes to the project's store,
    /// checked; what is missing or wrong is named.
    #[test]
    fn contents_in_git_lfs_come_along() {
        use sha2::{Digest, Sha256};
        let (tmp, src, _, _) = case();
        let from = tmp.path().join("lfs");
        std::fs::create_dir(&from).unwrap();
        let sum = |b: &[u8]| -> String {
            Sha256::digest(b)
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect()
        };
        let file = |path: &str, content: &[u8], there: Option<&[u8]>| {
            let oid = sum(content);
            if let Some(there) = there {
                std::fs::write(from.join(&oid), there).unwrap();
            }
            (path.to_string(), oid, content.len() as u64)
        };
        let files = [
            file("good.bin", b"good", Some(b"good")),
            file("gone.bin", b"gone", None),
            file("wrong.bin", b"right", Some(b"wrong")),
        ];
        let git = || {
            let mut c = Command::new("git");
            c.arg("-C").arg(&src);
            c
        };
        let private = tmp.path().join("private");
        std::fs::create_dir(&private).unwrap();
        let left = take_lfs(
            &git,
            &from,
            &private,
            &files,
            LFS_TOTAL_MAX,
            &Progress::default(),
        );
        assert_eq!(names(&left.missing), ["gone.bin", "wrong.bin"]);
        assert!(left.over.is_empty());
        let oid = &files[0].1;
        let at = src
            .join(".git/lfs/objects")
            .join(&oid[..2])
            .join(&oid[2..4])
            .join(oid);
        assert_eq!(std::fs::read(at).unwrap(), b"good");
        // Where the user's settings say.
        git_in(&src, &["config", "lfs.storage", "elsewhere"]);
        let left = take_lfs(
            &git,
            &from,
            &private,
            &files[..1],
            LFS_TOTAL_MAX,
            &Progress::default(),
        );
        assert_eq!(left, LfsLeft::default());
        assert!(src.join(".git/elsewhere/objects").exists());
    }

    /// A content is copied only while it is what its pointer says, within the
    /// limit for all of them, and not after a stop: never read whole.
    #[test]
    fn contents_in_git_lfs_are_taken_within_limits() {
        use sha2::{Digest, Sha256};
        let (tmp, src, _, _) = case();
        let from = tmp.path().join("lfs");
        std::fs::create_dir(&from).unwrap();
        let sum = |b: &[u8]| -> String {
            Sha256::digest(b)
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect()
        };
        let a = (sum(b"aaaa"), b"aaaa".to_vec());
        let b = (sum(b"bbbbbb"), b"bbbbbb".to_vec());
        std::fs::write(from.join(&a.0), &a.1).unwrap();
        // Longer than the pointer says, under the right name.
        std::fs::write(from.join(&b.0), b"bbbbbbbbbbbb").unwrap();
        let files = [
            ("a.bin".to_string(), a.0.clone(), 4),
            ("b.bin".to_string(), b.0.clone(), 6),
        ];
        let git = || {
            let mut c = Command::new("git");
            c.arg("-C").arg(&src);
            c
        };
        let private = tmp.path().join("private");
        std::fs::create_dir(&private).unwrap();
        // b.bin is longer than it says.
        let left = take_lfs(&git, &from, &private, &files[..2], 10, &Progress::default());
        assert_eq!(names(&left.missing), ["b.bin"]);
        // Over the limit for all of them: named apart, as the sandbox keeps it.
        let over = [("d.bin".to_string(), sum(b"dddddddd"), 8)];
        let left = take_lfs(&git, &from, &private, &over, 7, &Progress::default());
        assert_eq!(names(&left.over), ["d.bin"]);
        let mut done = Fetched {
            head: String::new(),
            dest: "refs/nanosb/x".into(),
            elsewhere: None,
            pointers: Vec::new(),
            lfs: Vec::new(),
            lfs_unread: None,
            others: Vec::new(),
            refused: Vec::new(),
            tips: Vec::new(),
        };
        let note = done.left_lfs(left).unwrap();
        assert!(
            note.starts_with("d.bin: their contents in Git LFS stayed"),
            "{note}"
        );
        // A stop ends it before the next piece.
        let stopped = Progress::default();
        stopped
            .stop
            .store(true, std::sync::atomic::Ordering::SeqCst);
        git_in(&src, &["config", "lfs.storage", "other"]);
        let left = take_lfs(&git, &from, &private, &files[..1], 8, &stopped);
        assert_eq!(names(&left.missing), ["a.bin"]);
        assert_eq!(std::fs::read_dir(&private).unwrap().count(), 0);
    }

    /// Other branches, a detached HEAD and stashes with work of their own come
    /// too, each under the sandbox's ref; one the project has already does not.
    #[test]
    fn work_beside_the_branch_comes_along() {
        let (_tmp, src, guest, shared) = case();
        bundle(&guest, &shared, "on the branch");
        git_in(&guest, &["checkout", "-q", "-b", "side/one"]);
        std::fs::write(guest.join("g"), "side").unwrap();
        git_in(&guest, &["add", "g"]);
        git_in(&guest, &["commit", "-qm", "side"]);
        git_in(&guest, &["branch", "plain", "main"]);
        // Names that differ only in `/` and `-` stay apart.
        git_in(&guest, &["checkout", "-q", "-b", "side-one", "main"]);
        git_in(&guest, &["commit", "-q", "--allow-empty", "-m", "dash"]);
        git_in(&guest, &["checkout", "-q", "side/one"]);
        std::fs::write(guest.join("g"), "stashed").unwrap();
        git_in(&guest, &["stash", "-q"]);
        let stash = git_in(&guest, &["rev-parse", "refs/stash"]);
        git_in(&guest, &["update-ref", "refs/nanosb-out/stash-0", &stash]);
        let out = shared.join("out.bundle").display().to_string();
        git_in(
            &guest,
            &[
                "bundle",
                "create",
                "-q",
                &out,
                "--branches",
                "--glob=refs/nanosb-out/*",
            ],
        );
        let git = || {
            let mut c = Command::new("git");
            c.arg("-C").arg(&src);
            c
        };
        let private = shared.with_file_name("private");
        let done = fetch_bundle(
            &git,
            &shared,
            Some("out.bundle"),
            &private,
            "nanosb/x",
            &mut place(&shared),
            None,
            None,
        )
        .unwrap();
        assert_eq!(
            done.others,
            ["branch/side-one", "branch/side/one", "stash-0"]
                .map(|n| format!("{}/{n}", place(&shared).side()))
        );
        assert!(done.refused.is_empty());
        let note = done.note().unwrap();
        assert!(note.contains("/stash-0"), "{note}");
        let incoming = git_in(&src, &["for-each-ref", "refs/nanosb-incoming"]);
        assert!(incoming.is_empty());
    }

    /// Names that a disk can take for one (`Fix` and `fix`), or that can't be beside each
    /// other, as an earlier save's `a` and a new `a/b`: each commit is on a ref after it.
    #[test]
    fn every_branch_is_kept_whatever_the_disk_makes_of_its_name() {
        let (_tmp, src, guest, shared) = case();
        let own = |branch: &str| {
            git_in(&guest, &["checkout", "-q", "-b", branch, "main"]);
            git_in(&guest, &["commit", "-q", "--allow-empty", "-m", branch]);
            // So that the test's own disk can have both.
            git_in(&guest, &["pack-refs", "--all"]);
            git_in(&guest, &["rev-parse", "HEAD"])
        };
        let mut made = vec![own("Fix"), own("fix"), own("a")];
        let git = || {
            let mut c = Command::new("git");
            c.arg("-C").arg(&src);
            c
        };
        let private = shared.with_file_name("private");
        let save = |text: &str| {
            git_in(&guest, &["checkout", "-q", "nanosb/x"]);
            std::fs::write(guest.join("f"), text).unwrap();
            git_in(&guest, &["add", "f"]);
            git_in(&guest, &["commit", "-qm", text]);
            let out = shared.join("out.bundle").display().to_string();
            git_in(&guest, &["bundle", "create", "-q", &out, "--branches"]);
            let name = Some("out.bundle");
            fetch_bundle(
                &git,
                &shared,
                name,
                &private,
                "nanosb/x",
                &mut place(&shared),
                None,
                None,
            )
            .unwrap()
        };
        let all_there = |done: &Fetched, made: &[String]| {
            assert!(done.refused.is_empty(), "{:?}", done.refused);
            for id in made {
                let at = done.tips.iter().find(|t| t.1 == *id);
                let at = &at.unwrap_or_else(|| panic!("{id} is not named")).0;
                assert_eq!(git_in(&src, &["rev-parse", at]), *id, "{at}");
            }
        };
        all_there(&save("one"), &made);
        git_in(&guest, &["branch", "-q", "-D", "a"]);
        made[2] = own("a/b");
        all_there(&save("two"), &made);
        // Nor does a new one take the place of what an earlier save brought.
        made.push(own("FIX"));
        all_there(&save("three"), &made);
        // One that goes on moves its ref forward, wherever that is: they don't pile up.
        let count = || {
            git_in(&src, &["for-each-ref", "refs/nanosb-more"])
                .lines()
                .count()
        };
        let before = count();
        for (n, branch) in ["Fix", "fix", "a/b", "FIX"].into_iter().enumerate() {
            git_in(&guest, &["checkout", "-q", branch]);
            git_in(&guest, &["commit", "-q", "--allow-empty", "-m", "more"]);
            git_in(&guest, &["pack-refs", "--all"]);
            let id = git_in(&guest, &["rev-parse", "HEAD"]);
            match branch {
                "FIX" => made[3] = id,
                _ => made[n] = id,
            }
        }
        all_there(&save("four"), &made);
        assert_eq!(count(), before);
        assert!(git_in(&src, &["for-each-ref", "refs/nanosb-incoming"]).is_empty());
    }

    /// A project with very many tags, which the sandbox's clone has too: a save takes
    /// about as long as without them. (It took minutes, one line for each.)
    #[test]
    fn a_project_with_many_tags_is_saved_in_time() {
        let (_tmp, src, guest, shared) = case();
        for repo in [&src, &guest] {
            many_tags(&|| Command::new("git"), repo, &shared);
        }
        // And work of its own, with ten tags on it.
        std::fs::write(guest.join("own"), "own").unwrap();
        git_in(&guest, &["add", "own"]);
        git_in(&guest, &["commit", "-qm", "own"]);
        let own = git_in(&guest, &["rev-parse", "HEAD"]);
        for n in 0..10 {
            git_in(&guest, &["tag", &format!("own{n}")]);
        }
        let out = shared.join("out.bundle").display().to_string();
        git_in(
            &guest,
            &["bundle", "create", "-q", &out, "--branches", "--tags"],
        );
        let git = || {
            let mut c = Command::new("git");
            c.arg("-C").arg(&src);
            c
        };
        let private = shared.with_file_name("private");
        let start = std::time::Instant::now();
        let name = Some("out.bundle");
        let done = fetch_bundle(
            &git,
            &shared,
            name,
            &private,
            "nanosb/x",
            &mut place(&shared),
            None,
            None,
        )
        .unwrap();
        let took = start.elapsed();
        assert!(took < Duration::from_secs(40), "{took:?}");
        assert_eq!(done.head, own);
        assert!(
            done.refused.is_empty() && done.others.is_empty(),
            "{done:?}"
        );
    }

    /// A name that is no UTF-8, the project's own and one of the sandbox's: the save goes
    /// on, and the commit is on a ref.
    #[test]
    fn names_in_another_encoding_stop_no_save() {
        let (_tmp, src, guest, shared) = case();
        git_in(&guest, &["commit", "-q", "--allow-empty", "-m", "side"]);
        let own = git_in(&guest, &["rev-parse", "HEAD"]);
        let main = git_in(&guest, &["rev-parse", "main"]);
        git_in(&guest, &["reset", "-q", "--hard", "HEAD~1"]);
        std::fs::write(guest.join("f"), "one").unwrap();
        git_in(&guest, &["add", "f"]);
        git_in(&guest, &["commit", "-qm", "one"]);
        // Packed: not every disk takes such a file.
        git_in(&guest, &["pack-refs", "--all"]);
        let packed = guest.join(".git/packed-refs");
        let mut text = std::fs::read(&packed).unwrap();
        for (id, name) in [
            (&own, &b"caf\xe9"[..]),
            (&own, b"caf\xe8"),
            (&main, b"t\xe9"),
        ] {
            text.extend(format!("{id} refs/tags/").bytes());
            text.extend(name);
            text.push(b'\n');
        }
        let text = String::from_utf8_lossy(&text).contains("sorted").then(|| {
            let end = text.iter().position(|b| *b == b'\n').unwrap();
            text[end + 1..].to_vec()
        });
        std::fs::write(&packed, text.unwrap()).unwrap();
        let out = shared.join("out.bundle").display().to_string();
        git_in(
            &guest,
            &["bundle", "create", "-q", &out, "--branches", "--tags"],
        );
        let git = || {
            let mut c = Command::new("git");
            c.arg("-C").arg(&src);
            c
        };
        let private = shared.with_file_name("private");
        let name = Some("out.bundle");
        let done = fetch_bundle(
            &git,
            &shared,
            name,
            &private,
            "nanosb/x",
            &mut place(&shared),
            None,
            None,
        )
        .unwrap();
        assert!(done.refused.is_empty(), "{:?}", done.refused);
        let at = done
            .tips
            .iter()
            .find(|t| t.1 == own)
            .expect("the tag's commit");
        assert_eq!(git_in(&src, &["rev-parse", &at.0]), own);
    }

    /// The sandbox's branch goes to a ref of its own where another one is in the way, by
    /// its letter case, as a folder, or by the same name: the same one at every save. So
    /// does a fork's.
    #[test]
    fn a_branch_never_takes_the_ref_of_another_sandbox() {
        let (_tmp, src, _guest, shared) = case();
        let g = |args: &[&str]| {
            let mut c = Command::new("git");
            c.arg("-C").arg(&src).args(args);
            c
        };
        let commit = |text: &str| {
            git_in(&src, &["checkout", "-q", "--detach", "main"]);
            git_in(&src, &["commit", "-q", "--allow-empty", "-m", text]);
            git_in(&src, &["rev-parse", "HEAD"])
        };
        let on = |text: &str| {
            git_in(&src, &["commit", "-q", "--allow-empty", "-m", text]);
            git_in(&src, &["rev-parse", "HEAD"])
        };
        let theirs = commit("theirs");
        let taken = ["refs/nanosb/a", "refs/nanosb/Fix", "refs/nanosb/same"];
        for name in taken {
            git_in(&src, &["update-ref", name, &theirs]);
        }
        let folder = |name: &str| {
            let dir = shared.join(name);
            std::fs::create_dir_all(&dir).unwrap();
            dir
        };
        for (n, branch) in ["a/b", "fix", "same"].into_iter().enumerate() {
            let dir = folder(&format!("sb{n}"));
            let of = || Place::of(Some(&dir), &shared, branch).unwrap();
            let one = commit(&format!("one of {branch}"));
            let first = write_main(&g, branch, &one, &mut of()).unwrap();
            assert_eq!(first, of().own_main());
            let two = on("two");
            assert_eq!(write_main(&g, branch, &two, &mut of()).unwrap(), first);
            assert_eq!(git_in(&src, &["rev-parse", &first]), two);
        }
        for name in taken {
            assert_eq!(git_in(&src, &["rev-parse", name]), theirs, "{name}");
        }
        let count = || {
            git_in(&src, &["for-each-ref", "refs/nanosb"])
                .lines()
                .count()
        };
        assert_eq!(count(), 6);

        // A free name is its own, also after its branch was rewritten.
        let dir = folder("free");
        let of = |dir: &Path| Place::of(Some(dir), &shared, "nanosb/free").unwrap();
        let one = commit("one");
        let free = "refs/nanosb/free";
        assert_eq!(
            write_main(&g, "nanosb/free", &one, &mut of(&dir)).unwrap(),
            free
        );
        let other = commit("rewritten");
        assert_eq!(
            write_main(&g, "nanosb/free", &other, &mut of(&dir)).unwrap(),
            free
        );
        assert_eq!(
            git_in(&src, &["rev-parse", "refs/nanosb/free-moved-1"]),
            one
        );
        // A fork has a copy of the record, and goes on from the same commit.
        let fork = folder("fork");
        std::fs::copy(dir.join(Place::FILE), fork.join(Place::FILE)).unwrap();
        let next = on("the fork's");
        let forks = write_main(&g, "nanosb/free", &next, &mut of(&fork)).unwrap();
        assert_ne!(forks, free);
        assert_ne!(of(&fork).side(), of(&dir).side());
        assert_eq!(git_in(&src, &["rev-parse", free]), other);
        assert_eq!(of(&fork).own_main(), forks);
    }

    /// A branch that is called as the sandbox's own would be shown.
    #[test]
    fn the_sandbox_s_branch_is_the_one_of_that_name() {
        let came = |id: &str, name: &str| Came {
            id: id.repeat(5),
            name: name.to_string(),
            raw: Vec::new(),
        };
        let main = "refs/heads/x";
        let odd = came("0123abcd", "refs/heads/x-0123abcd");
        let exact = came("89abcdef", main);
        let both = [odd.clone(), exact.clone()];
        assert_eq!(main_of(&both, main), Some(&exact));
        assert_eq!(main_of(&both[..1], main), Some(&odd));
    }

    /// Commits that could not be looked at, and that git has deleted since, don't make
    /// every later save incomplete.
    #[test]
    fn commits_that_are_gone_are_no_longer_due() {
        let (_tmp, src, _guest, shared) = case();
        let g = |args: &[&str]| {
            let mut c = Command::new("git");
            c.arg("-C").arg(&src).args(args);
            c
        };
        let due = shared.join("due.json");
        let unread = |tips: &[&str]| Unread {
            tips: tips.iter().map(|t| t.to_string()).collect(),
            base: vec!["1".repeat(40)],
            why: "git: no time".into(),
        };
        let gone = "2".repeat(40);
        let mut ledger = Ledger {
            files: Vec::new(),
            unread: vec![unread(&[&gone])],
        };
        ledger.store(Some(&due)).unwrap();
        ledger.look(&g, &[]);
        assert!(ledger.unread.is_empty(), "{ledger:?}");
        // Where git says nothing, it stays, and says so.
        let mut ledger = Ledger::load(Some(&due)).unwrap();
        let broken = |_: &[&str]| {
            let mut c = Command::new("sh");
            c.args(["-c", "exit 1"]);
            c
        };
        let came = Came {
            id: git_in(&src, &["rev-parse", "HEAD"]),
            name: "refs/heads/b".into(),
            raw: Vec::new(),
        };
        ledger.look(&broken, std::slice::from_ref(&came));
        assert_eq!(ledger.unread.len(), 2, "{ledger:?}");
        assert_eq!(ledger.unread[1].tips, [came.id]);
        ledger.look(&g, &[]);
        assert!(ledger.unread.is_empty(), "{ledger:?}");
    }

    /// What could not be looked at for files in Git LFS is looked at again, also once
    /// the user has merged it.
    #[test]
    fn commits_that_could_not_be_read_stay_due() {
        let (_tmp, src, guest, shared) = case();
        let oid = "e".repeat(64);
        let pointer =
            format!("version https://git-lfs.github.com/spec/v1\noid sha256:{oid}\nsize 4\n");
        std::fs::write(guest.join("a.bin"), pointer).unwrap();
        git_in(&guest, &["add", "."]);
        bundle(&guest, &shared, "one");
        let broken = std::cell::Cell::new(true);
        let real = src.display().to_string();
        let git = || {
            // (`sh` leaves out the one command that fails.)
            let mut c = Command::new("sh");
            let script = match broken.get() {
                true => "case \"$*\" in *--objects*) exit 1;; esac; exec git -C \"$0\" \"$@\"",
                false => "exec git -C \"$0\" \"$@\"",
            };
            c.args(["-c", script, &real]);
            c
        };
        let private = shared.with_file_name("private");
        let due = private.with_file_name("due.json");
        let fetch = || {
            fetch_bundle(
                &git,
                &shared,
                Some("out.bundle"),
                &private,
                "nanosb/x",
                &mut place(&shared),
                Some(&due),
                None,
            )
            .unwrap()
        };
        assert!(fetch().unsaved().is_some());
        git_in(&src, &["merge", "-q", "refs/nanosb/x"]);
        bundle(&guest, &shared, "two");
        assert!(
            fetch().unsaved().is_some(),
            "the first commit is still unread"
        );
        broken.set(false);
        let done = fetch();
        assert_eq!(done.lfs, [("a.bin".to_string(), oid, 4)]);
        assert!(done.unsaved().is_none());
        // A list that can't be read is no empty one.
        std::fs::write(&due, "{").unwrap();
        let name = "nanosb/x";
        fetch_bundle(
            &git,
            &shared,
            Some("out.bundle"),
            &private,
            name,
            &mut place(&shared),
            Some(&due),
            None,
        )
        .unwrap_err();
    }

    /// Where git fails, nobody knows that the project has a commit: it counts as
    /// work that stayed in the sandbox.
    #[test]
    fn a_git_that_fails_is_no_proof_that_the_project_has_it() {
        let (_tmp, src, guest, shared) = case();
        git_in(&guest, &["branch", "side"]);
        git_in(&guest, &["checkout", "-q", "side"]);
        git_in(&guest, &["commit", "-q", "--allow-empty", "-m", "side"]);
        git_in(&guest, &["checkout", "-q", "nanosb/x"]);
        bundle(&guest, &shared, "one");
        let from = guest.display().to_string();
        git_in(&src, &["fetch", "-q", &from, "+refs/heads/*:refs/in/*"]);
        let came = |name: &str| Came {
            id: git_in(&guest, &["rev-parse", name]),
            name: format!("refs/heads/{name}"),
            raw: Vec::new(),
        };
        let came = [came("nanosb/x"), came("side")];
        for failing in ["rev-list", "for-each-ref"] {
            let g = |args: &[&str]| {
                let mut c = Command::new("git");
                c.arg("-C").arg(&src);
                match args[0] == failing {
                    true => c.arg("no-such-command"),
                    false => c.args(args),
                };
                c
            };
            let more = "refs/nanosb-more/x";
            let side = others(&g, &came, "refs/heads/nanosb/x", more);
            assert!(side.new.is_empty() && side.tips.is_empty(), "{side:?}");
            assert_eq!(side.refused.len(), 1, "{failing}: {side:?}");
        }
    }

    /// Thousands of refs on one commit: one check for the commit, at most
    /// MORE_MAX kept in one transaction, the rest named; nothing is left
    /// under `refs/nanosb-incoming`.
    #[test]
    fn many_refs_are_kept_in_one_go_up_to_a_limit() {
        let (_tmp, src, guest, shared) = case();
        bundle(&guest, &shared, "on the branch");
        git_in(&guest, &["checkout", "-q", "-b", "many", "main"]);
        git_in(&guest, &["commit", "-q", "--allow-empty", "-m", "own"]);
        let tip = git_in(&guest, &["rev-parse", "HEAD"]);
        let refs: String = (0..1500)
            .map(|n| format!("create refs/heads/b{n:04} {tip}\n"))
            .collect();
        let mut c = Command::new("git");
        c.arg("-C").arg(&guest).args(["update-ref", "--stdin"]);
        run_with(c, "", refs.into_bytes()).unwrap();
        git_in(&guest, &["checkout", "-q", "nanosb/x"]);
        let out = shared.join("out.bundle").display().to_string();
        git_in(&guest, &["bundle", "create", "-q", &out, "--branches"]);
        let git = || {
            let mut c = Command::new("git");
            c.arg("-C").arg(&src);
            c
        };
        let private = shared.with_file_name("private");
        let t = std::time::Instant::now();
        let done = fetch_bundle(
            &git,
            &shared,
            Some("out.bundle"),
            &private,
            "nanosb/x",
            &mut place(&shared),
            None,
            None,
        )
        .unwrap();
        assert!(t.elapsed() < Duration::from_secs(60), "{:?}", t.elapsed());
        assert_eq!(done.others.len(), MORE_MAX);
        assert!(done.refused[0].starts_with(&format!("its refs beyond the first {MORE_MAX}")));
        assert!(done.unsaved().is_some());
        assert!(git_in(&src, &["for-each-ref", "refs/nanosb-incoming"]).is_empty());
    }

    /// A large file that holds a pointer's first line, and thousands of
    /// changed files: the real pointer is found, and nothing is taken for
    /// one that is not.
    #[test]
    fn pointers_are_found_among_many_and_large_files() {
        let (_tmp, src, guest, shared) = case();
        let version = "version https://git-lfs.github.com/spec/v1\n";
        let big = format!("{version}{}", "x".repeat(2 << 20));
        std::fs::write(guest.join("big.txt"), big).unwrap();
        std::fs::create_dir(guest.join("many")).unwrap();
        for n in 0..3000 {
            std::fs::write(guest.join(format!("many/f{n}")), format!("{n}\n")).unwrap();
        }
        let oid = "b".repeat(64);
        let pointer = format!("{version}oid sha256:{oid}\nsize 9\n");
        std::fs::create_dir(guest.join("sub")).unwrap();
        std::fs::write(guest.join("sub/.gitattributes"), "*.bin filter=lfs -text\n").unwrap();
        std::fs::write(guest.join("sub/real.bin"), pointer).unwrap();
        git_in(&guest, &["add", "."]);
        bundle(&guest, &shared, "many");
        let git = || {
            let mut c = Command::new("git");
            c.arg("-C").arg(&src);
            c
        };
        let private = shared.with_file_name("private");
        let done = fetch_bundle(
            &git,
            &shared,
            Some("out.bundle"),
            &private,
            "nanosb/x",
            &mut place(&shared),
            None,
            None,
        )
        .unwrap();
        assert_eq!(done.lfs_unread, None);
        assert_eq!(done.lfs, [("sub/real.bin".to_string(), oid, 9)]);
    }

    /// A pointer with no `.gitattributes` that names Git LFS (attributes from
    /// elsewhere, or a file left after `git lfs untrack`) still counts.
    #[test]
    fn a_pointer_without_attributes_is_found() {
        let (_tmp, src, guest, shared) = case();
        let oid = "d".repeat(64);
        let pointer =
            format!("version https://git-lfs.github.com/spec/v1\noid sha256:{oid}\nsize 4\n");
        std::fs::write(guest.join("left.bin"), pointer).unwrap();
        git_in(&guest, &["add", "."]);
        bundle(&guest, &shared, "left");
        let git = || {
            let mut c = Command::new("git");
            c.arg("-C").arg(&src);
            c
        };
        let private = shared.with_file_name("private");
        let done = fetch_bundle(
            &git,
            &shared,
            Some("out.bundle"),
            &private,
            "nanosb/x",
            &mut place(&shared),
            None,
            None,
        )
        .unwrap();
        assert_eq!(done.lfs, [("left.bin".to_string(), oid, 4)]);
    }

    /// Without Git LFS in the branch's `.gitattributes`, many changed files
    /// are no reason to look: the save is complete.
    #[test]
    fn many_changed_files_without_lfs_are_saved() {
        let (_tmp, src, guest, shared) = case();
        std::fs::create_dir(guest.join("many")).unwrap();
        for n in 0..30_000 {
            std::fs::write(
                guest.join(format!("many/a-rather-long-file-name-{n:05}")),
                "",
            )
            .unwrap();
        }
        git_in(&guest, &["add", "."]);
        bundle(&guest, &shared, "many");
        let git = || {
            let mut c = Command::new("git");
            c.arg("-C").arg(&src);
            c
        };
        let private = shared.with_file_name("private");
        let done = fetch_bundle(
            &git,
            &shared,
            Some("out.bundle"),
            &private,
            "nanosb/x",
            &mut place(&shared),
            None,
            None,
        )
        .unwrap();
        assert_eq!((done.lfs_unread.as_deref(), done.lfs.len()), (None, 0));
        assert!(done.unsaved().is_none());
        // With Git LFS: the one pointer among them is found.
        let oid = "c".repeat(64);
        let pointer =
            format!("version https://git-lfs.github.com/spec/v1\noid sha256:{oid}\nsize 3\n");
        std::fs::write(guest.join(".gitattributes"), "*.bin filter=lfs -text\n").unwrap();
        std::fs::write(guest.join("many/one.bin"), pointer).unwrap();
        git_in(&guest, &["add", "."]);
        bundle(&guest, &shared, "and one");
        let done = fetch_bundle(
            &git,
            &shared,
            Some("out.bundle"),
            &private,
            "nanosb/x",
            &mut place(&shared),
            None,
            None,
        )
        .unwrap();
        assert_eq!(done.lfs_unread, None);
        assert_eq!(done.lfs, [("many/one.bin".to_string(), oid, 3)]);
    }

    /// Names a guest can give that git refuses as refs.
    #[test]
    fn ref_names_are_checked_as_git_does() {
        for good in [
            "refs/nanosb-more/x/branch/a/b",
            "refs/nanosb-more/x/stash-0",
        ] {
            assert!(ref_name_ok(good), "{good}");
        }
        for bad in [
            "a..b", "a/.b", "a b", "a~1", "a.lock", "a/", "a//b", "a@{1}", "a\u{1b}",
        ] {
            assert!(!ref_name_ok(bad), "{bad}");
        }
    }

    /// A stop ends a git under way and every one after it on that thread.
    #[test]
    fn a_stop_ends_git_at_once() {
        let progress = Progress::default();
        let _on = Stopping::on(&progress);
        // While it runs it counts as progress, though nothing is copied.
        let mut c = Command::new("sh");
        c.args(["-c", "sleep 3"]);
        run(c, "").unwrap();
        let moved = progress.moved.load(std::sync::atomic::Ordering::SeqCst);
        assert!((2..=5).contains(&moved), "{moved}");
        progress
            .stop
            .store(true, std::sync::atomic::Ordering::SeqCst);
        let mut c = Command::new("sh");
        c.args(["-c", "sleep 30"]);
        let t = std::time::Instant::now();
        assert!(run(c, "").is_err());
        assert!(t.elapsed() < Duration::from_secs(5));
    }

    /// Only a bundle that is one, and whole.
    #[test]
    fn what_is_no_whole_bundle_is_refused() {
        let (_t, src, guest, shared) = case();
        bundle(&guest, &shared, "one");
        let file = shared.join("out.bundle");
        std::fs::remove_file(&file).unwrap();
        let from = guest.display().to_string();
        git_in(&shared, &["clone", "-q", &from, "out.bundle"]);
        assert!(fetch(&src, &shared).is_err());
        std::fs::remove_dir_all(&file).unwrap();
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&guest, &file).unwrap();
            assert!(fetch(&src, &shared).is_err());
            std::fs::remove_file(&file).unwrap();
        }
        // A bundle that says it needs nothing, and lacks a commit.
        bundle(&guest, &shared, "two");
        let r = "refs/heads/nanosb/x";
        let out = file.display().to_string();
        git_in(&guest, &["bundle", "create", "-q", &out, r, "^HEAD~"]);
        let bytes = std::fs::read(&file).unwrap();
        let text = String::from_utf8_lossy(&bytes[..bytes.len().min(4096)]).into_owned();
        let needs = text.lines().find(|l| l.starts_with('-')).unwrap();
        let at = text.find(needs).unwrap();
        let mut lying = bytes[..at].to_vec();
        lying.extend(&bytes[at + needs.len() + 1..]);
        std::fs::write(&file, lying).unwrap();
        assert!(fetch(&src, &shared).is_err());
        assert_eq!(git_in(&src, &["for-each-ref", "refs/nanosb*"]), "");
    }
}
