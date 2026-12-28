//! The host's own view of a sandbox's project clone.
//!
//! The agent writes everything in its clone, `.git` included, so the host
//! never lets git open it: git obeys what it finds there (its settings, links
//! to other places), and what the host commits from a clone goes to the user's
//! repository and from there into the next sandbox. [`CloneGit`] reads the
//! few files that say what the agent did (HEAD, refs, index, exclude list) by
//! handle ([`nanosb_platform::beneath`]), checks them, and puts them in a git
//! directory of the host's own with settings the host wrote. Every host git,
//! libgit2 or the command, works on that one.
//!
//! Attributes come from the `.gitattributes` files of the working tree alone:
//! `.git/info/attributes` is not looked at, so a file that only that one gives
//! to Git LFS is committed whole.
//!
//! Content that is saved is read by handle too, so a folder swapped for a
//! link while the agent runs leads nowhere. What git itself reads by path
//! (status, diff) is only shown to the user.

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use git2::Oid;
use nanosb_platform::beneath::{is_refusal, Dir, Kind};
use serde::{Deserialize, Serialize};

use crate::big_blob;
use crate::clone_worker::{in_time, io_problem, over_a_limit, problem, up_to, Problem};
use crate::guest_end::{guests_of, Guests};
use crate::lfs::{Pointer, Refused, Store, POINTER_MAX};
use crate::looks::{self, Turn};
use crate::user_repo::UserRepo;

/// Limits for what is read from the agent's `.git`.
const SMALL: u64 = 1 << 20;
const REF_MAX: u64 = 8 << 10;
const REFS_MAX: u64 = 64 << 20;
const INDEX_MAX: u64 = 1 << 30;
/// The index as it was read, in the host's git directory.
const INDEX_READ: &str = "index.read";
/// The largest file whose line ends are converted.
const TEXT_MAX: u64 = 100 << 20;
/// The largest file that is committed, and the largest pack that is taken over,
/// or file that goes to Git LFS.
const FILE_MAX: u64 = 4 << 30;
const PACK_MAX: u64 = 64 << 30;

/// Where an extra git worktree is, as a path; its parts; how many of them.
const WORKTREE_PATH: u64 = 4 << 10;
const WORKTREE_PARTS: usize = 100;
const WORKTREES: usize = 100;

/// What reading a clone's `.git` may cost. It is done in the program itself
/// when the clone is only looked at, every few seconds: starting a worker takes
/// longer than reading a usual one.
#[derive(Debug)]
struct Budget {
    until: Instant,
    /// Names and refs.
    left: Cell<usize>,
    /// It was not enough.
    hit: Cell<bool>,
}

impl Budget {
    /// To look at it.
    fn look() -> Self {
        Self::new(Duration::from_secs(10), 300_000)
    }

    /// To save it, in a worker.
    fn save() -> Self {
        Self::new(
            Duration::from_secs(up_to(600).min(1 << 30)),
            up_to(5_000_000) as usize,
        )
    }

    fn new(time: Duration, count: usize) -> Self {
        Self {
            until: Instant::now() + time,
            left: Cell::new(count),
            hit: Cell::new(false),
        }
    }

    fn spend(&self, n: usize) -> Result<(), String> {
        let left = self.left.get().checked_sub(n);
        self.left.set(left.unwrap_or(0));
        if left.is_none() {
            self.hit.set(true);
            return Err(over_a_limit("its .git has too much in it"));
        }
        if Instant::now() > self.until {
            self.hit.set(true);
            return Err(over_a_limit("reading its .git took too long"));
        }
        Ok(())
    }

    /// [`Budget::spend`] of nothing: whether there is time left.
    fn in_time(&self) -> Result<(), String> {
        if Instant::now() > self.until {
            self.hit.set(true);
            return Err(over_a_limit("reading its files took too long"));
        }
        Ok(())
    }

    /// The names in `dir`, called `what`.
    fn names(&self, what: &str, dir: &Dir) -> Result<Vec<OsString>, String> {
        let names = dir.names_up_to(self.left.get()).map_err(|e| {
            // The names it says are too many.
            self.hit.set(e.kind() == std::io::ErrorKind::Other);
            why(what, &e)
        })?;
        self.spend(names.len() + 1)?;
        Ok(names)
    }
}

/// A setting for a repository with files in Git LFS: git tells whether a file
/// changed by its size and time alone, which are the same in the guest and on
/// the host. Without `git-lfs` it would compare the content with the pointer
/// otherwise, and the next `git add -A` would commit the whole file.
pub(crate) const BY_SIZE_AND_TIME: &str = "[core]\n\tcheckStat = minimal\n\ttrustctime = false\n";

/// Git's file modes.
const FILE: u32 = 0o100_644;
const EXEC: u32 = 0o100_755;
const LINK: u32 = 0o120_000;
const GITLINK: u32 = 0o160_000;

/// Where a repository that a sandbox writes to is: its working tree, and its
/// git directory where that is not the `.git` in it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Place {
    pub tree: PathBuf,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub git: Option<GitAt>,
}

/// The git directory a `.git` file named (a git worktree's, a submodule's)
/// before any sandbox had the folder: the file is not read again.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GitAt {
    /// A folder no sandbox can replace, and the git directory of the
    /// repository below it.
    pub under: PathBuf,
    pub common: PathBuf,
    /// The worktree's own directory in that; empty when it has none.
    pub own: PathBuf,
}

impl From<&Path> for Place {
    fn from(clone: &Path) -> Self {
        Self {
            tree: clone.to_path_buf(),
            git: None,
        }
    }
}

/// A [`Place`] by handle.
struct Opened {
    tree: Dir,
    git: Dir,
    own: Option<Dir>,
    git_path: PathBuf,
}

impl Place {
    fn open(&self) -> Result<Opened, String> {
        let Some(at) = &self.git else {
            let (tree, git) = CloneGit::real_git(&self.tree)?;
            return Ok(Opened {
                tree,
                git,
                own: None,
                git_path: self.tree.join(".git"),
            });
        };
        let tree = Dir::open(&self.tree)
            .map_err(|e| format!("{} could not be opened: {e}", self.tree.display()))?;
        let gone = |e: std::io::Error| format!("its git directory could not be opened: {e}");
        let git = Dir::open(&at.under)
            .and_then(|d| d.walk(&at.common))
            .map_err(gone)?;
        let own = match at.own.as_os_str().is_empty() {
            true => None,
            false => Some(git.walk(&at.own).map_err(gone)?),
        };
        Ok(Opened {
            tree,
            git,
            own,
            git_path: at.under.join(&at.common),
        })
    }
}

/// See the module docs.
#[derive(Debug)]
pub struct CloneGit {
    /// The host's git directory.
    dir: tempfile::TempDir,
    /// The clone's working tree and its `.git`.
    tree: Dir,
    git: Dir,
    /// A worktree's own directory, with its HEAD and index.
    own: Option<Dir>,
    /// Where its HEAD and index are, to say so.
    own_path: PathBuf,
    clone: PathBuf,
    /// The folder that was there when it was opened, where there are ids.
    folder: Option<nanosb_platform::fs::FileId>,
    /// The clone's `HEAD`, as `ref: …` or an id.
    head: String,
    /// Its index when it was read.
    /// What each of the clone's refs holds.
    refs: BTreeMap<String, Oid>,
    /// Refs whose name or content git would not write.
    odd_refs: Vec<String>,
    /// Loose objects that came from the clone (`xx/yyy…`).
    taken: HashSet<String>,
    /// Its `.git`, and the objects of the project's repository.
    git_path: PathBuf,
    source_objects: Option<PathBuf>,
    settings: Settings,
    /// A link in the working tree is a link, not a file with its target in it.
    links: bool,
    /// A file the guest may not run is not to be run: so in a clone made for a
    /// guest, not in a folder of the user's, where Windows keeps no modes.
    modes: bool,
    /// Entries of the host's index that [`settle`] changed: as they were, and as
    /// they are now.
    settled: Vec<(git2::IndexEntry, git2::IndexEntry)>,
    /// The agent's extra git worktrees: their name and where they are in the
    /// clone, if they are.
    worktrees: Vec<(String, Option<PathBuf>)>,
    /// The first file whose mode a commit could not read, and why.
    unread_mode: RefCell<Option<String>>,
    /// Contents in Git LFS: see [`Lfs`].
    lfs: RefCell<Lfs>,
    /// Of a look that comes by itself.
    _turn: Option<Turn>,
}

/// What is known of a clone's contents in Git LFS.
#[derive(Debug, Default)]
struct Lfs {
    /// Of files that were committed here: where they are in the working tree.
    new: HashMap<Pointer, PathBuf>,
    /// The project has them, checked.
    good: HashSet<Pointer>,
    /// The files whose content is neither in the clone nor in the project.
    missing: BTreeSet<String>,
    /// The refs that hold contents that came from the clone to the project.
    came: BTreeSet<String>,
}

fn why(what: &str, e: &std::io::Error) -> String {
    if is_refusal(e) {
        problem(
            Problem::Untouchable,
            format!(
                "{what} in its .git is a link or not what git makes there, so git was not run on it"
            ),
        )
    } else {
        let why = format!("{what} in its .git could not be read: {e}");
        match e.kind() {
            // Larger, or more, than was asked for.
            std::io::ErrorKind::Other => over_a_limit(why),
            _ => io_problem(e, why),
        }
    }
}

/// `Ok(None)` when there is none.
fn optional<T>(what: &str, r: std::io::Result<T>) -> Result<Option<T>, String> {
    match r {
        Ok(t) => Ok(Some(t)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(why(what, &e)),
    }
}

fn is_hex(s: &str, len: usize) -> bool {
    s.len() == len && s.bytes().all(|b| b.is_ascii_hexdigit())
}

pub(crate) fn slashes(p: &Path) -> String {
    let s = p.to_string_lossy();
    if cfg!(windows) {
        s.replace('\\', "/")
    } else {
        s.into_owned()
    }
}

/// The VM of the sandbox that a clone is of, for who writes to its `.git`.
#[derive(Debug, Clone, Copy)]
pub enum Vm {
    /// It may run: a lock file that is there is its git's.
    Runs,
    /// It is down, since then where that is known.
    Down(Option<std::time::SystemTime>),
}

impl Vm {
    /// That of `clone`, whose sandbox is down. A fork may still run in it.
    pub(crate) fn of(clone: &Path) -> Self {
        let homes = [
            Some(nanosb_platform::sys::nanosb_home()),
            crate::project::other_home(),
        ];
        let homes = homes.into_iter().flatten();
        let guests = homes.map(|home| guests_of(&home.join("sandboxes"), clone));
        guests.max().unwrap_or(Guests::Unknown).into()
    }
}

impl From<Guests> for Vm {
    fn from(guests: Guests) -> Self {
        match guests {
            Guests::Unknown => Self::Down(None),
            Guests::Ended(end) => Self::Down(Some(end)),
            Guests::Run => Self::Runs,
        }
    }
}

const INDEX_LOCK: &str = "index.lock";

/// Take git's lock `name` in `dir`, which is at `at`.
fn lock(dir: &Dir, at: &Path, name: &str, bytes: &[u8], vm: Vm) -> Result<(), String> {
    free(dir, at, name, vm)?;
    dir.create(name, bytes).map_err(|e| {
        if e.kind() == std::io::ErrorKind::AlreadyExists {
            return held(at, name);
        }
        // (A full disk: what is left of ours would hold git up.)
        let _ = dir.remove(name);
        format!("writing to its .git: {e}")
    })
}

/// `Err`: somebody has the lock `name`. One that a guest left goes: it is not newer than
/// the end of its VM. A newer one is the user's own git's, which may be at work in the
/// clone, or waits for an editor; and where the end is not known nobody can tell.
fn free(dir: &Dir, at: &Path, name: &str, vm: Vm) -> Result<(), String> {
    let made = match dir.file(name).and_then(|f| f.metadata()) {
        Ok(m) => m.modified().ok(),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        // (A link, or a folder: no git makes those.)
        Err(_) => Some(std::time::SystemTime::UNIX_EPOCH),
    };
    let left = match (vm, made) {
        (Vm::Down(Some(end)), Some(made)) => made <= end,
        _ => false,
    };
    if left && dir.remove(name).is_ok() {
        return Ok(());
    }
    Err(held(at, name))
}

fn held(at: &Path, name: &str) -> String {
    format!(
        "git is at work there, or was cut short: {} is there. If no git runs in it, delete that file and try again",
        at.join(name).display()
    )
}

impl CloneGit {
    /// The clone at `clone`, to look at it: its objects are read where they
    /// are, so this may show the user what a running agent swaps in, and
    /// nothing of it may be kept. See [`CloneGit::open_to_save`].
    pub fn open(clone: &Path) -> Result<Self, String> {
        Self::open_at(&clone.into())
    }

    /// [`CloneGit::open`] wherever its git directory is.
    pub fn open_at(place: &Place) -> Result<Self, String> {
        Self::open_within(place, &Budget::look())
    }

    /// [`CloneGit::open`] for a look that is repeated by itself: one at a time,
    /// until this is dropped, and none for a while after one that hit a limit
    /// ([`looks`]). `Err` says so.
    pub fn look(clone: &Path) -> Result<Self, String> {
        Self::look_at(&clone.into())
    }

    /// [`CloneGit::look`] at a repository wherever its git directory is.
    pub fn look_at(place: &Place) -> Result<Self, String> {
        let turn = Turn::of(&place.tree)?;
        let budget = Budget::look();
        let mut its = Self::open_within(place, &budget).inspect_err(|why| {
            if budget.hit.get() {
                looks::hit_a_limit(&place.tree, why);
            }
        })?;
        its._turn = Some(turn);
        Ok(its)
    }

    fn at_own(mut self, place: &Place) -> Self {
        if let Some(at) = &place.git {
            self.own_path = self.git_path.join(&at.own);
        }
        self
    }

    fn open_within(place: &Place, budget: &Budget) -> Result<Self, String> {
        let at = place.open()?;
        let source = crate::project::source_of(&place.tree);
        let settings = Settings::of(source.as_ref());
        Self::build(
            at.tree,
            at.git,
            at.own,
            &place.tree,
            &at.git_path,
            None,
            settings,
            budget,
        )
        .map(|its| its.at_own(place))
    }

    /// The clone at `clone` of the repository at `source`, to fetch from it
    /// into `source`: the objects `source` lacks are taken over by handle, all
    /// others are `source`'s own.
    pub fn open_to_save(clone: &Path, source: &UserRepo) -> Result<Self, String> {
        Self::open_at_to_save(&clone.into(), source)
    }

    /// [`CloneGit::open_to_save`] wherever its git directory is.
    pub fn open_at_to_save(place: &Place, source: &UserRepo) -> Result<Self, String> {
        let at = place.open()?;
        let settings = Settings::of(Some(source));
        let source = source.open()?;
        let objects = source.commondir().join("objects");
        let budget = Budget::save();
        Self::build(
            at.tree,
            at.git,
            at.own,
            &place.tree,
            &at.git_path,
            Some(&objects),
            settings,
            &budget,
        )
        .map(|its| its.at_own(place))
    }

    fn real_git(clone: &Path) -> Result<(Dir, Dir), String> {
        let tree = Dir::open(clone)
            .map_err(|e| format!("{} could not be opened: {e}", clone.display()))?;
        let git = tree.dir(".git").map_err(|e| {
            if is_refusal(&e) {
                problem(
                    Problem::Untouchable,
                    ".git is not a real directory, so git was not run on it",
                )
            } else if e.kind() == std::io::ErrorKind::NotFound {
                "it has no .git directory any more".to_string()
            } else {
                format!("its .git could not be opened: {e}")
            }
        })?;
        Ok((tree, git))
    }

    #[allow(clippy::too_many_arguments)]
    fn build(
        tree: Dir,
        git: Dir,
        worktree: Option<Dir>,
        clone: &Path,
        git_path: &Path,
        source_objects: Option<&Path>,
        settings: Settings,
        budget: &Budget,
    ) -> Result<Self, String> {
        // Its refs and objects would be another repository's.
        if optional("commondir", git.kind("commondir"))?.is_some() {
            return Err(problem(
                Problem::Untouchable,
                "its .git points to another repository, so git was not run on it",
            ));
        }
        let made = |e: std::io::Error| format!("the host's copy of its .git: {e}");
        let dir = tempfile::Builder::new()
            .prefix("nanosb-git-")
            .tempdir()
            .map_err(made)?;
        let at = dir.path().to_path_buf();
        for d in [
            "objects/info",
            "objects/pack",
            "refs/heads",
            "info",
            "logs/refs",
        ] {
            std::fs::create_dir_all(at.join(d)).map_err(made)?;
        }

        // A worktree has a HEAD and an index of its own.
        let own = worktree.as_ref().unwrap_or(&git);
        let head = own.read("HEAD", SMALL).map_err(|e| why("HEAD", &e))?;
        let head = String::from_utf8_lossy(&head).trim().to_string();
        let named = head
            .strip_prefix("ref:")
            .map(str::trim)
            .filter(|n| n.starts_with("refs/") && git2::Reference::is_valid_name(n));
        let head = match named {
            Some(name) => format!("ref: {name}"),
            None if is_hex(&head, 40) => head,
            None => return Err("its HEAD is not one git writes".to_string()),
        };
        std::fs::write(at.join("HEAD"), format!("{head}\n")).map_err(made)?;

        let (refs, odd_refs) = read_refs(&git, budget)?;
        let mut packed = String::new();
        for (name, id) in &refs {
            packed.push_str(&format!("{id} {name}\n"));
        }
        std::fs::write(at.join("packed-refs"), packed).map_err(made)?;

        // Older stashes are only in the log.
        if source_objects.is_some() {
            let log = git
                .walk(Path::new("logs/refs"))
                .and_then(|d| d.read("stash", REFS_MAX));
            if let Ok(log) = log {
                std::fs::write(at.join("logs/refs/stash"), log).map_err(made)?;
            }
        }
        let index_max = match source_objects {
            Some(_) => up_to(INDEX_MAX),
            None => INDEX_MAX / 4,
        };
        // (Before it is copied: its time, as git compares it with the files'.)
        let index_time = own
            .file("index")
            .ok()
            .and_then(|f| f.metadata().ok())
            .and_then(|m| m.modified().ok());
        optional("index", own.copy_out("index", &at.join("index"), index_max))?;
        let keep_time = || {
            if let Some(time) = index_time {
                let copy = std::fs::OpenOptions::new()
                    .write(true)
                    .open(at.join("index"));
                let _ = copy.and_then(|f| f.set_modified(time));
            }
        };
        keep_time();
        if source_objects.is_some() && at.join("index").exists() {
            std::fs::copy(at.join("index"), at.join(INDEX_READ)).map_err(made)?;
        }
        if let Some(shallow) = optional("shallow", git.read("shallow", REFS_MAX))? {
            let shallow = String::from_utf8_lossy(&shallow).into_owned();
            if !shallow.lines().all(|l| is_hex(l, 40)) {
                return Err("its .git/shallow is not one git writes".to_string());
            }
            std::fs::write(at.join("shallow"), shallow).map_err(made)?;
        }
        if let Some(info) = optional("info", git.dir("info"))? {
            if let Some(text) = optional("info/exclude", info.read("exclude", SMALL))? {
                std::fs::write(at.join("info/exclude"), text).map_err(made)?;
            }
        }

        let taken = take_objects(&git, git_path, &at, source_objects, budget)?;
        let nested = nested_lfs(&at.join("index"), &tree);
        // On Windows the user's setting is off as a rule (Git for Windows), and
        // says nothing of a clone that was given its links ([`fit_for_guest`]).
        let links = (blind() || settings.symlinks) && !turned_off(&git, "symlinks");
        let modes = !turned_off(&git, "filemode");
        std::fs::write(
            at.join("config"),
            config(&git, clone, &settings, links, nested)?,
        )
        .map_err(made)?;
        let mut settled = Vec::new();
        if blind_to_modes() && at.join("index").exists() {
            settled = settle(&at, &tree, settings.file_mode.then_some(modes), budget)?;
            if !settled.is_empty() {
                keep_time();
            }
        }
        // Only a save has a use for them.
        let worktrees = match (&worktree, source_objects) {
            (None, Some(_)) => find_worktrees(&tree, &git)?,
            _ => Vec::new(),
        };
        let folder = nanosb_platform::fs::path_file_id(clone).ok();
        Ok(Self {
            dir,
            tree,
            git,
            own: worktree,
            own_path: git_path.to_path_buf(),
            clone: clone.to_path_buf(),
            folder,
            head,
            refs,
            odd_refs,
            taken,
            git_path: git_path.to_path_buf(),
            source_objects: source_objects.map(Path::to_path_buf),
            settings,
            links,
            modes,
            settled,
            worktrees,
            unread_mode: RefCell::default(),
            lfs: RefCell::default(),
            _turn: None,
        })
    }

    /// The host's git directory (`--git-dir`; also what to fetch from).
    pub fn git_dir(&self) -> &Path {
        self.dir.path()
    }

    /// The clone's working tree (`--work-tree`).
    pub fn work_tree(&self) -> &Path {
        &self.clone
    }

    /// libgit2 on the host's git directory.
    pub fn repo(&self) -> Result<git2::Repository, String> {
        crate::bring::few_files();
        git2::Repository::open(self.dir.path())
            .map_err(|e| format!("the clone cannot be opened: {e}"))
    }

    /// The branch it is on; `None` for a detached HEAD.
    pub fn branch(&self) -> Option<&str> {
        self.head.strip_prefix("ref: refs/heads/")
    }

    /// The commit it is on.
    pub fn head_id(&self) -> Option<Oid> {
        match self.head.strip_prefix("ref: ") {
            Some(name) => self.refs.get(name).copied(),
            None => Oid::from_str(&self.head).ok(),
        }
    }

    /// The commits its remote's branches were at.
    pub fn remote_tips(&self) -> impl Iterator<Item = Oid> + '_ {
        let refs = self.refs.iter();
        refs.filter(|(name, _)| name.starts_with("refs/remotes/"))
            .map(|(_, id)| *id)
    }

    /// The commit its branch `name` is at.
    pub fn branch_tip(&self, name: &str) -> Option<Oid> {
        self.refs.get(&format!("refs/heads/{name}")).copied()
    }

    /// Refs that name nothing git could read.
    pub fn odd_refs(&self) -> &[String] {
        &self.odd_refs
    }

    /// The extra git worktrees the agent made (`git worktree add`): the name
    /// of each, and the host's view of it. `None`: it is not in the clone.
    pub fn worktrees(&self) -> Vec<(String, Result<Option<Self>, String>)> {
        let open = |name: &str, rel: &Path| {
            let own = self
                .git
                .walk(&Path::new("worktrees").join(name))
                .map_err(|e| why("worktrees", &e))?;
            let failed = |e: std::io::Error| format!("{} could not be opened: {e}", rel.display());
            Self::build(
                self.tree.walk(rel).map_err(failed)?,
                self.git.walk(Path::new("")).map_err(failed)?,
                Some(own),
                &self.clone.join(rel),
                &self.git_path,
                self.source_objects.as_deref(),
                self.settings.clone(),
                &Budget::save(),
            )
        };
        self.worktrees
            .iter()
            .map(|(name, rel)| match rel {
                Some(rel) => (slashes(rel), open(name, rel).map(Some)),
                None => (name.clone(), Ok(None)),
            })
            .collect()
    }

    /// The paths [`CloneGit::commit_all`] would commit, sorted.
    pub fn uncommitted(&self) -> Result<Vec<Vec<u8>>, String> {
        let repo = self.repo()?;
        let index = repo.index().map_err(|e| format!("its index: {e}"))?;
        let statuses = repo
            .statuses(Some(
                git2::StatusOptions::new()
                    .include_untracked(true)
                    .recurse_untracked_dirs(true)
                    .exclude_submodules(true),
            ))
            .map_err(|e| format!("its status: {e}"))?;
        let mut paths: Vec<Vec<u8>> = statuses.iter().map(|s| s.path_bytes().to_vec()).collect();
        // Those are left out above: git would open them as repositories.
        let links = index.iter().filter(|i| i.mode == GITLINK);
        paths.extend(links.map(|i| i.path));
        paths.sort();
        paths.dedup();
        // A worktree in the clone is no part of this one.
        let others = self.worktrees.iter().filter_map(|(_, rel)| rel.as_ref());
        for other in others {
            paths.retain(|p| path_of(p).is_none_or(|p| !p.starts_with(other)));
        }
        Ok(paths)
    }

    /// What git ignores in the clone, so that a save does not have it: files, and
    /// folders as one, with a `/`. Empty ones are left out: the places of a sandbox's
    /// mounts are such.
    pub fn ignored(&self) -> Result<Vec<String>, String> {
        let repo = self.repo()?;
        let statuses = repo
            .statuses(Some(
                git2::StatusOptions::new()
                    .include_ignored(true)
                    .recurse_ignored_dirs(false)
                    .exclude_submodules(true),
            ))
            .map_err(|e| format!("its status: {e}"))?;
        let ignored = statuses.iter().filter(|s| s.status().is_ignored());
        let mut names: Vec<String> = ignored
            .filter(|s| {
                let path = s.path_bytes();
                let Some(rel) = path_of(path.strip_suffix(b"/").unwrap_or(path)) else {
                    return true;
                };
                // (Opened by handle: what is there is the agent's.)
                match self.clone.join(&rel).symlink_metadata() {
                    Ok(m) if m.is_dir() => {
                        let all = self.tree.walk(&rel).and_then(|dir| dir.names_up_to(0));
                        all.is_err()
                    }
                    Ok(m) => m.len() > 0,
                    Err(_) => false,
                }
            })
            .map(|s| String::from_utf8_lossy(s.path_bytes()).into_owned())
            .collect();
        names.sort();
        Ok(names)
    }

    /// A name for `paths` and what each of them holds now: another content, or
    /// another list, has another name.
    pub fn fingerprint(&self, paths: &[Vec<u8>]) -> Result<String, String> {
        use sha2::{Digest, Sha256};
        let mut all = Sha256::new();
        for path in paths {
            all.update(path);
            all.update([0]);
            let shown = String::from_utf8_lossy(path);
            let failed = |e: &dyn std::fmt::Display| format!("{shown} could not be read: {e}");
            let rel = path_of(path.strip_suffix(b"/").unwrap_or(path))
                .ok_or_else(|| format!("{shown} is not a name this computer can read"))?;
            let at = self.tree.parent(&rel);
            let kind = at
                .as_ref()
                .map_err(|e| e.kind())
                .and_then(|(dir, name)| dir.kind(name).map_err(|e| e.kind()));
            match (kind, &at) {
                (Ok(Kind::File { exec }), Ok((dir, name))) => {
                    let exec = exec
                        || (blind_to_modes()
                            && dir.executable(name).is_ok_and(|x| x == Some(true)));
                    all.update(if exec { b"x" } else { b"f" });
                    let mut file = dir.file(name).map_err(|e| failed(&e))?;
                    let mut one = Sha256::new();
                    let mut buf = vec![0; 256 << 10];
                    loop {
                        let n = std::io::Read::read(&mut file, &mut buf).map_err(|e| failed(&e))?;
                        if n == 0 {
                            break;
                        }
                        one.update(&buf[..n]);
                    }
                    all.update(one.finalize());
                }
                (Ok(Kind::Link), Ok((dir, name))) => {
                    all.update(b"l");
                    all.update(dir.read_link(name).map_err(|e| failed(&e))?);
                }
                (Ok(Kind::Dir), _) => all.update(b"d"),
                _ => all.update(b"-"),
            }
            all.update([0]);
        }
        Ok(all.finalize().iter().map(|b| format!("{b:02x}")).collect())
    }

    /// Commit every uncommitted change of the working tree onto its HEAD, in
    /// the host's git directory ([`CloneGit::write_back`] tells the clone).
    /// `None`: there was nothing to commit.
    pub fn commit_all(
        &self,
        message: &str,
        name: &str,
        email: &str,
    ) -> Result<Option<Oid>, String> {
        self.commit_all_or(message, name, email, &[])
    }

    /// [`CloneGit::commit_all`] of `paths` only, as they are now.
    pub fn commit_paths(
        &self,
        paths: &[Vec<u8>],
        message: &str,
        name: &str,
        email: &str,
    ) -> Result<Option<Oid>, String> {
        self.commit_paths_or(paths, message, name, email, &[], false)
    }

    /// [`CloneGit::commit_paths`], but the commit holds only `paths` on top of
    /// HEAD: what else is staged stays staged, not committed.
    pub fn commit_only(
        &self,
        paths: &[Vec<u8>],
        message: &str,
        name: &str,
        email: &str,
    ) -> Result<Option<Oid>, String> {
        self.commit_paths_or(paths, message, name, email, &[], true)
    }

    /// [`CloneGit::commit_all`], but one of `known` if it is that very commit
    /// but for its time: an earlier try made it, and could not save the rest.
    pub(crate) fn commit_all_or(
        &self,
        message: &str,
        name: &str,
        email: &str,
        known: &[Oid],
    ) -> Result<Option<Oid>, String> {
        self.commit_paths_or(&self.uncommitted()?, message, name, email, known, false)
    }

    /// `only`: see [`CloneGit::commit_only`].
    fn commit_paths_or(
        &self,
        paths: &[Vec<u8>],
        message: &str,
        name: &str,
        email: &str,
        known: &[Oid],
        only: bool,
    ) -> Result<Option<Oid>, String> {
        let by = &git2::Signature::now(name, email).map_err(|e| e.to_string())?;
        let repo = self.repo()?;
        let e = |what: &str| {
            let what = what.to_string();
            move |e: git2::Error| format!("{what}: {e}")
        };
        let mut index = repo.index().map_err(e("its index"))?;
        for path in paths {
            self.stage(&repo, &mut index, path)?;
        }
        if paths.is_empty() {
            return Ok(None);
        }
        let parent = match repo.head() {
            Ok(h) => Some(h.peel_to_commit().map_err(e("its HEAD commit"))?),
            Err(e) if e.code() == git2::ErrorCode::UnbornBranch => None,
            Err(x) => return Err(e("its HEAD")(x)),
        };
        let tree = match only {
            false => index.write_tree().map_err(e("writing its tree"))?,
            true => {
                // HEAD's tree with each of `paths` as the index has it now.
                let mut on_head = git2::Index::new().map_err(e("an index"))?;
                if let Some(p) = &parent {
                    let tree = p.tree().map_err(e("its HEAD tree"))?;
                    on_head.read_tree(&tree).map_err(e("its HEAD tree"))?;
                }
                for path in paths {
                    let Some(rel) = path_of(path.strip_suffix(b"/").unwrap_or(path)) else {
                        continue;
                    };
                    match index.get_path(&rel, 0) {
                        Some(entry) => on_head.add(&entry).map_err(e("its tree"))?,
                        None => {
                            let _ = on_head.remove_path(&rel);
                            let _ = on_head.remove_dir(&rel, 0);
                        }
                    }
                }
                on_head
                    .write_tree_to(&repo)
                    .map_err(e("writing its tree"))?
            }
        };
        // Files that went with their folder while they were read are no deletions.
        let gone = match self.folder {
            Some(id) => !nanosb_platform::fs::path_file_id(&self.clone).is_ok_and(|now| now == id),
            None => !self.clone.exists(),
        };
        if gone {
            return Err(format!(
                "{} was moved or removed while it was read",
                self.clone.display()
            ));
        }
        index.write().map_err(e("writing its index"))?;
        // (The index is written before the check below, as it always was. It
        // is the host's own copy, in the host's git directory: the clone is
        // told of it only by write_back, after a commit, so one written here
        // with nothing to commit changes nothing the agent sees.)
        if parent.as_ref().is_some_and(|p| p.tree_id() == tree) {
            return Ok(None);
        }
        let tree = repo.find_tree(tree).map_err(e("its tree"))?;
        let parents: Vec<&git2::Commit<'_>> = parent.iter().collect();
        let before: Vec<Oid> = parents.iter().map(|p| p.id()).collect();
        let same = known.iter().find(|id| {
            repo.find_commit(**id).is_ok_and(|c| {
                c.tree_id() == tree.id()
                    && c.message().ok() == Some(message)
                    && c.parent_ids().eq(before.iter().copied())
            })
        });
        if let Some(id) = same {
            let on = match self.head.strip_prefix("ref: ") {
                Some(name) => repo.reference(name, *id, true, "").map(|_| ()),
                None => repo.set_head_detached(*id),
            };
            return on.map(|()| Some(*id)).map_err(e("its HEAD"));
        }
        repo.commit(Some("HEAD"), by, by, message, &tree, &parents)
            .map(Some)
            .map_err(e("the commit"))
    }

    /// Put `path` of the working tree, as it is now, in `index`.
    fn stage(
        &self,
        repo: &git2::Repository,
        index: &mut git2::Index,
        path: &[u8],
    ) -> Result<(), String> {
        let shown = String::from_utf8_lossy(path).into_owned();
        let rel = path_of(path.strip_suffix(b"/").unwrap_or(path))
            .ok_or_else(|| format!("{shown} is not a name this computer can read"))?;
        let failed = |e: &dyn std::fmt::Display| format!("{shown} could not be read: {e}");
        let gone = |index: &mut git2::Index| {
            index
                .remove_path(&rel)
                .map_err(|e| format!("removing {shown}: {e}"))
        };
        let (dir, name) = match self.tree.parent(&rel) {
            Ok(at) => at,
            // Its folder is gone, or a file or a link now.
            Err(e) if is_refusal(&e) || e.kind() == std::io::ErrorKind::NotFound => {
                return gone(index)
            }
            Err(e) => return Err(failed(&e)),
        };
        let was = index.get_path(&rel, 0).map(|e| (e.mode, e.id));
        let (mode, id) = match dir.kind(name) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                return match was {
                    // A submodule that was never checked out.
                    Some((GITLINK, _)) => Ok(()),
                    _ => gone(index),
                };
            }
            Err(e) => return Err(failed(&e)),
            Ok(Kind::Link) => {
                let to = dir.read_link(name).map_err(|e| failed(&e))?;
                (LINK, repo.blob(&to).map_err(|e| failed(&e))?)
            }
            Ok(Kind::File { exec }) => {
                let was_mode = was.map_or(FILE, |(mode, _)| mode);
                let runs = match self.settings.file_mode {
                    true if blind_to_modes() => dir.executable(name).unwrap_or_else(|e| {
                        let mut unread = self.unread_mode.borrow_mut();
                        unread.get_or_insert_with(|| format!("{shown}: {e}"));
                        None
                    }),
                    true => Some(exec),
                    // A user's git that has no use for modes: as it was.
                    false => None,
                };
                let mode = mode_of(runs, was_mode, self.modes || !blind());
                let mut file = dir.file(name).map_err(|e| failed(&e))?;
                let size = file.metadata().map_err(|e| failed(&e))?.len();
                if !self.links && matches!(was, Some((LINK, _))) && size < SMALL {
                    let mut to = Vec::new();
                    std::io::Read::read_to_end(&mut file, &mut to).map_err(|e| failed(&e))?;
                    let id = repo.blob(&to).map_err(|e| failed(&e))?;
                    return add(index, path, LINK, id, None);
                }
                let lfs = is_lfs(repo, &rel);
                if size > up_to(if lfs { PACK_MAX } else { FILE_MAX }) {
                    return Err(over_a_limit(format!(
                        "{shown} is too large to commit ({} GB)",
                        size >> 30
                    )));
                }
                in_time()?;
                if lfs {
                    let seen = file.metadata().map_err(|e| failed(&e))?;
                    let id = self
                        .lfs_blob(repo, file, size, &rel)
                        .map_err(|e| failed(&e))?;
                    // Git compares such a file by its size and time, or it would
                    // be a change for ever where there is no `git-lfs`.
                    return add(index, path, mode, id, Some(&seen));
                }
                let id = self
                    .blob(repo, &rel, file, was.map(|w| w.1))
                    .map_err(|e| failed(&e))?;
                (mode, id)
            }
            Ok(Kind::Dir) => {
                let inside = dir.dir(name).map_err(|e| failed(&e))?;
                match self.nested(inside, &rel)? {
                    Some(id) => (GITLINK, id),
                    None if matches!(was, Some((GITLINK, _))) => return Ok(()),
                    // Its files are listed themselves.
                    None => return gone(index),
                }
            }
            Ok(Kind::Other) => return gone(index),
        };
        add(index, path, mode, id, None)
    }

    /// The pointer to `file` (at `rel`), which `.gitattributes` gives to Git LFS,
    /// as a blob. Its content is taken from where it is when the commit is
    /// saved ([`CloneGit::give_lfs`]). Nothing is run for it, `git-lfs` neither.
    fn lfs_blob(
        &self,
        repo: &git2::Repository,
        mut file: std::fs::File,
        size: u64,
        rel: &Path,
    ) -> Result<Oid, String> {
        let e = |e: std::io::Error| e.to_string();
        // It may be the pointer itself: nobody got the content.
        if size < POINTER_MAX as u64 {
            let mut bytes = Vec::new();
            std::io::Read::read_to_end(&mut file, &mut bytes).map_err(e)?;
            if bytes.is_empty() || Pointer::parse(&bytes).is_some() {
                return repo.blob(&bytes).map_err(|e| e.to_string());
            }
            std::io::Seek::rewind(&mut file).map_err(e)?;
        }
        let pointer = Pointer::of(&mut file, &mut std::io::sink()).map_err(e)?;
        let text = pointer.text();
        self.lfs.borrow_mut().new.insert(pointer, rel.to_path_buf());
        repo.blob(text.as_bytes()).map_err(|e| e.to_string())
    }

    /// Whether `store` has the content of `pointer`, checked once.
    pub(crate) fn has_good(&self, store: &Store, pointer: &Pointer) -> bool {
        if self.lfs.borrow().good.contains(pointer) {
            return store.has(pointer);
        }
        let good = store.has_good(pointer);
        if good {
            self.lfs.borrow_mut().good.insert(pointer.clone());
        }
        good
    }

    /// Where the clone may have the content of `pointer`, of the file at `path`:
    /// its LFS store, the file that was committed here, and that file in the
    /// working tree (`git lfs pull` left it there; a store may be cleaned).
    fn lfs_places(&self, pointer: &Pointer, path: &str) -> Vec<std::io::Result<std::fs::File>> {
        let dir = self.git.walk(&Path::new("lfs").join(pointer.folder()));
        let mut out = vec![dir.and_then(|d| d.file(&pointer.oid))];
        let mut rels: Vec<PathBuf> = self
            .lfs
            .borrow()
            .new
            .get(pointer)
            .cloned()
            .into_iter()
            .collect();
        rels.extend(path_of(path.as_bytes()).filter(|p| !rels.contains(p)));
        for rel in rels {
            let file = self.tree.parent(&rel).and_then(|(d, name)| d.file(name));
            // The pointer itself is no content: only one of its size counts.
            let right = |f: &std::fs::File| f.metadata().is_ok_and(|m| m.len() == pointer.size);
            // (A link there, or no file, is no content either.)
            out.push(match file {
                Ok(f) if right(&f) => Ok(f),
                _ => Err(std::io::ErrorKind::NotFound.into()),
            });
        }
        out
    }

    /// Whether the clone's git keeps contents in Git LFS in another place
    /// (`lfs.storage`), which is not looked into.
    pub(crate) fn lfs_elsewhere(&self) -> bool {
        let text = self.git.read("config", SMALL).unwrap_or_default();
        let text = String::from_utf8_lossy(&text).to_lowercase();
        let mut inside = false;
        text.lines().map(str::trim).any(|line| {
            if line.starts_with('[') {
                inside = line.starts_with("[lfs");
                return false;
            }
            inside
                && line
                    .split('=')
                    .next()
                    .is_some_and(|k| k.trim() == "storage")
        })
    }

    /// Whether the clone has a content for `pointer`, right or not. `Err`: it
    /// can't be read.
    pub(crate) fn has_lfs(&self, pointer: &Pointer, path: &str) -> Result<bool, String> {
        let mut found = false;
        for place in self.lfs_places(pointer, path) {
            match place {
                Ok(_) => found = true,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => return Err(why("lfs", &e)),
            }
        }
        Ok(found)
    }

    /// Put the content of `pointer`, that of the file at `path`, into `store`.
    /// `again`: the content was read for the commit just now, so one that is
    /// not what its pointer says, or gone, changed meanwhile: the answer says
    /// to commit again, not to delete it.
    pub(crate) fn give_lfs(
        &self,
        pointer: &Pointer,
        path: &str,
        store: &Store,
        again: bool,
    ) -> Result<(), String> {
        let mut refused = None;
        for file in self.lfs_places(pointer, path).into_iter().flatten() {
            match store.take(file, pointer) {
                Ok(()) => {
                    let mut lfs = self.lfs.borrow_mut();
                    lfs.good.insert(pointer.clone());
                    return Ok(());
                }
                Err(Refused::Other) => refused = Some(Refused::Other),
                Err(e) => {
                    return Err(problem(
                        Problem::Lfs,
                        format!("the content (Git LFS) of {path} {e}"),
                    ))
                }
            }
        }
        if again {
            return Err(problem(
                Problem::Lfs,
                format!("{path} changed while it was committed (Git LFS). Commit it again"),
            ));
        }
        let place = Path::new(".git/lfs").join(pointer.folder());
        let place = self.clone.join(place).join(&pointer.oid);
        Err(problem(
            Problem::Lfs,
            match refused {
                Some(why) => format!(
                    "the content (Git LFS) of {path} {why}: delete {} if nobody needs it",
                    place.display()
                ),
                None => format!("the content (Git LFS) of {path} went away meanwhile"),
            },
        ))
    }

    /// The files in Git LFS that a commit made here holds new, with their
    /// paths, in the order of their paths.
    pub(crate) fn new_lfs(&self) -> Vec<(Pointer, String)> {
        let mut new: Vec<(Pointer, String)> = self
            .lfs
            .borrow()
            .new
            .iter()
            .map(|(p, at)| (p.clone(), at.to_string_lossy().into_owned()))
            .collect();
        new.sort_by(|a, b| a.1.cmp(&b.1));
        new
    }

    pub(crate) fn lfs_is_missing(&self, path: &str) {
        self.lfs.borrow_mut().missing.insert(path.to_string());
    }

    /// The files whose content is neither in the clone nor in the project; and
    /// the refs that hold contents that came from the clone to the project.
    pub(crate) fn lfs_result(&self) -> (Vec<String>, Vec<String>) {
        let lfs = self.lfs.borrow();
        let came = lfs.came.iter().cloned().collect();
        (lfs.missing.iter().cloned().collect(), came)
    }

    /// A file whose mode a commit could not read, and why: it was saved with the
    /// mode git had, or as one that may not be run.
    pub(crate) fn unread_mode(&self) -> Option<String> {
        self.unread_mode.borrow().clone()
    }

    pub(crate) fn lfs_came_into(&self, refs: impl Iterator<Item = String>) {
        self.lfs.borrow_mut().came.extend(refs);
    }

    /// `file` as a blob, its line ends as `.gitattributes` asks for.
    fn blob(
        &self,
        repo: &git2::Repository,
        rel: &Path,
        mut file: std::fs::File,
        was: Option<Oid>,
    ) -> Result<Oid, String> {
        use git2::{AttrCheckFlags, AttrValue};
        let attr = |name: &str| {
            let value = repo.get_attr_bytes(rel, name, AttrCheckFlags::FILE_THEN_INDEX);
            value.ok().flatten()
        };
        let text = attr("text");
        // (Told apart by where they point to, so not to be copied first.)
        let always = match AttrValue::always_bytes(text) {
            AttrValue::True => true,
            AttrValue::Unspecified => {
                matches!(AttrValue::always_bytes(attr("eol")), AttrValue::Bytes(_))
            }
            _ => false,
        };
        let unset = matches!(AttrValue::always_bytes(text), AttrValue::Unspecified);
        let auto = text == Some(b"auto") || (unset && !always && self.settings.autocrlf == "input");
        let ident = matches!(AttrValue::always_bytes(attr("ident")), AttrValue::True);
        let size = file.metadata().map_err(|e| e.to_string())?.len();
        if (always || auto || ident) && size <= TEXT_MAX {
            let mut bytes = Vec::new();
            std::io::Read::read_to_end(&mut file, &mut bytes).map_err(|e| e.to_string())?;
            let crlf = |b: &[u8]| b.windows(2).any(|w| w == b"\r\n");
            // As git: `auto` leaves binary files, and those saved with CRLF.
            let leave = auto
                && !always
                && (bytes.contains(&0)
                    || bytes
                        .iter()
                        .enumerate()
                        .any(|(i, b)| *b == b'\r' && bytes.get(i + 1) != Some(&b'\n'))
                    || was
                        .and_then(|id| repo.find_blob(id).ok())
                        .is_some_and(|b| crlf(b.content())));
            if (always || auto) && !leave && crlf(&bytes) {
                let mut out = Vec::with_capacity(bytes.len());
                for (i, b) in bytes.iter().enumerate() {
                    if *b != b'\r' || bytes.get(i + 1) != Some(&b'\n') {
                        out.push(*b);
                    }
                }
                bytes = out;
            }
            if ident {
                bytes = without_ident(&bytes);
            }
            return repo.blob(&bytes).map_err(|e| e.to_string());
        }
        if size >= big_blob::BIG as u64 {
            return big_blob::put(file, size, &self.dir.path().join("objects"));
        }
        let mut to = repo.blob_writer(None).map_err(|e| e.to_string())?;
        std::io::copy(&mut file, &mut to).map_err(|e| e.to_string())?;
        to.commit().map_err(|e| e.to_string())
    }

    /// The commit a repository in the clone (`dir`, at `rel`) is at, which is
    /// all that can be saved of it. `None`: it is none. `Err`: it has work that
    /// is nowhere else.
    fn nested(&self, dir: Dir, rel: &Path) -> Result<Option<Oid>, String> {
        let shown = rel.display();
        let mut git_path = self.clone.join(rel).join(".git");
        let git = match dir.kind(".git") {
            Err(_) => return Ok(None),
            Ok(Kind::Dir) => dir.dir(".git").map_err(|e| why(&format!("{shown}"), &e))?,
            // A submodule's git directory, in the clone's.
            Ok(Kind::File { .. }) => {
                let text = dir.read(".git", SMALL).map_err(|e| e.to_string())?;
                let text = String::from_utf8_lossy(&text).into_owned();
                let to = text.strip_prefix("gitdir:").map(str::trim).unwrap_or("");
                let (module, at) = self.module(rel, to).ok_or_else(|| {
                    problem(
                        Problem::Untouchable,
                        format!("the repository {shown} inside it points to another place"),
                    )
                })?;
                git_path = at;
                module
            }
            Ok(_) => return Err(format!("the repository {shown} inside it is a link")),
        };
        let its = Self::build(
            dir,
            git,
            None,
            &self.clone.join(rel),
            &git_path,
            None,
            self.settings.clone(),
            &Budget::save(),
        )
        .map_err(|e| format!("the repository {shown} inside it: {e}"))?;
        let repo = its.repo()?;
        let clean = repo
            .statuses(Some(
                git2::StatusOptions::new()
                    .include_untracked(true)
                    .exclude_submodules(true),
            ))
            .is_ok_and(|s| s.is_empty());
        // Submodules of its own.
        let index = repo
            .index()
            .map_err(|e| format!("the repository {shown} inside it: {e}"))?;
        for link in index.iter().filter(|i| i.mode == GITLINK) {
            let Some(inner) = path_of(&link.path) else {
                continue;
            };
            let at = rel.join(&inner);
            let Ok(dir) = its.tree.walk(&inner) else {
                continue;
            };
            if self.nested(dir, &at)?.is_some_and(|id| id != link.id) {
                return Err(format!(
                    "the repository {} inside it is at a commit {shown} does not name",
                    at.display()
                ));
            }
        }
        let head = repo.head().ok().and_then(|h| h.target());
        if clean && head.is_none() && its.refs.is_empty() {
            return Ok(None);
        }
        let own = || {
            problem(
                Problem::Unpushed,
                format!("the repository {shown} inside it has work that is nowhere else"),
            )
        };
        // What this project's own submodule entry names, if it is one.
        let known = self
            .repo()?
            .head()
            .and_then(|h| h.peel_to_tree())
            .and_then(|t| t.get_path(rel).map(|e| e.id()))
            .ok();
        let published = || -> Result<bool, git2::Error> {
            let mut walk = repo.revwalk()?;
            if let Some(known) = known.filter(|k| repo.find_commit(*k).is_ok()) {
                walk.hide(known)?;
            }
            for (name, id) in &its.refs {
                match name.starts_with("refs/remotes/") {
                    true => walk.hide(*id)?,
                    false => walk.push(repo.find_object(*id, None)?.peel_to_commit()?.id())?,
                }
            }
            if let Some(head) = head {
                walk.push(head)?;
            }
            Ok(walk.next().is_none())
        };
        match head {
            Some(h) if clean && published().unwrap_or(false) => Ok(Some(h)),
            _ => Err(own()),
        }
    }

    /// The git directory `to` (as the `.git` file in `rel` names it) of a
    /// submodule, in the `.git/modules` of a repository in this clone, and its
    /// path.
    fn module(&self, rel: &Path, to: &str) -> Option<(Dir, PathBuf)> {
        let at = resolve(rel, to)?;
        let names: Vec<&OsStr> = at.iter().collect();
        let inside = names
            .windows(3)
            .any(|w| w[0] == ".git" && w[1] == "modules");
        if !inside {
            return None;
        }
        Some((self.tree.walk(&at).ok()?, self.clone.join(at)))
    }

    /// What git was in the middle of there (a merge, say), which a commit made
    /// here would cut short.
    pub fn in_the_middle_of(&self) -> Option<&'static str> {
        let own = self.own.as_ref().unwrap_or(&self.git);
        [
            ("MERGE_HEAD", "a merge"),
            ("rebase-merge", "a rebase"),
            ("rebase-apply", "a rebase"),
            ("CHERRY_PICK_HEAD", "a cherry-pick"),
            ("REVERT_HEAD", "a revert"),
        ]
        .into_iter()
        .find(|(name, _)| own.kind(name).is_ok())
        .map(|(_, what)| what)
    }

    /// Whether the index there still holds what was read: git writes the times
    /// of files in it whenever it looks at them.
    fn index_is_as_read(&self, own: &Dir) -> bool {
        let entries = |file: &Path| -> Option<Vec<_>> {
            if !file.exists() {
                return Some(Vec::new());
            }
            let index = git2::Index::open(file).ok()?;
            let one = |e: git2::IndexEntry| (e.path, e.mode, e.id, e.flags >> 12, e.flags_extended);
            Some(index.iter().map(one).collect())
        };
        let now = self.dir.path().join("index.now");
        let _ = std::fs::remove_file(&now);
        match own.copy_out("index", &now, INDEX_MAX) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => return false,
            _ => {}
        }
        let now = entries(&now);
        now.is_some() && now == entries(&self.dir.path().join(INDEX_READ))
    }

    /// The commit the host's git directory is on: what git, not the agent, wrote
    /// there last.
    fn host_head(&self) -> Option<Oid> {
        let read = |name: &str| std::fs::read_to_string(self.dir.path().join(name)).ok();
        let head = read("HEAD")?;
        let head = head.trim();
        let Some(name) = head.strip_prefix("ref: ") else {
            return Oid::from_str(head).ok();
        };
        match read(name) {
            Some(id) => Oid::from_str(id.trim()).ok(),
            None => self.refs.get(name).copied(),
        }
    }

    /// Give the clone the contents of its new files in Git LFS from the
    /// project's `store`, and have git know those files by size and time.
    fn write_back_lfs(&self, store: &Store) -> std::io::Result<()> {
        let lfs = self.lfs.borrow();
        if lfs.new.is_empty() {
            return Ok(());
        }
        for pointer in lfs.new.keys().filter(|p| store.has(p)) {
            let mut to = self.git.make_dir("lfs")?;
            for part in pointer.folder().iter() {
                to = to.make_dir(part)?;
            }
            if to.kind(&pointer.oid).is_ok() {
                continue;
            }
            let tmp = format!("tmp_nanosb{}", std::process::id());
            let _ = to.remove(&tmp);
            to.copy_in(&store.place(pointer), &tmp)?;
            to.rename(&tmp, &pointer.oid)?;
        }
        let text = self.git.read("config", SMALL)?;
        let mut text = String::from_utf8_lossy(&text).into_owned();
        if !text.contains(BY_SIZE_AND_TIME) {
            text.push_str(&format!("\n{BY_SIZE_AND_TIME}"));
            let tmp = format!("config.nanosb{}", std::process::id());
            let _ = self.git.remove(&tmp);
            self.git.create(&tmp, text.as_bytes())?;
            self.git.rename(&tmp, "config")?;
        }
        Ok(())
    }

    /// [`CloneGit::write_back_with`] where no file was committed.
    pub fn write_back(&self, vm: Vm) -> Result<(), String> {
        self.write_back_with(vm, None)
    }

    /// Tell the clone, which lives on, what was committed here: the new
    /// objects, its branch (or detached HEAD) and its index. Only over what
    /// was read, so nothing the agent did since is lost. `vm`: whether a
    /// lock file that is there can be one its guest left.
    /// `lfs`: the project's store, which has the contents of new files in Git LFS.
    pub(crate) fn write_back_with(&self, vm: Vm, lfs: Option<&Store>) -> Result<(), String> {
        let e = |e: std::io::Error| format!("writing to its .git: {e}");
        let Some(new) = self.host_head() else {
            return Ok(());
        };
        let objects = self.git.dir("objects").map_err(e)?;
        let ours = Dir::open(&self.dir.path().join("objects")).map_err(e)?;
        for two in ours.names().map_err(e)? {
            if !is_hex(&two.to_string_lossy(), 2) {
                continue;
            }
            let from = ours.dir(&two).map_err(e)?;
            for rest in from.names().map_err(e)? {
                let id = format!("{}/{}", two.to_string_lossy(), rest.to_string_lossy());
                if self.taken.contains(&id) {
                    continue;
                }
                let to = objects.make_dir(&two).map_err(e)?;
                if to.kind(&rest).is_ok() {
                    continue;
                }
                let bytes = from.read(&rest, u64::MAX - 1).map_err(e)?;
                let tmp = format!("tmp_obj_nanosb{}", std::process::id());
                let _ = to.remove(&tmp);
                to.create(&tmp, &bytes).map_err(e)?;
                to.rename(&tmp, &rest).map_err(e)?;
            }
        }
        if let Some(store) = lfs {
            self.write_back_lfs(store).map_err(e)?;
        }
        self.unsettle()?;
        // Its index is locked first, as its own git does: while that is at work,
        // or after it was, nothing is changed. (A worktree has one of its own.)
        let own = self.own.as_ref().unwrap_or(&self.git);
        let index = std::fs::read(self.dir.path().join("index")).map_err(e)?;
        lock(own, &self.own_path, INDEX_LOCK, &index, vm)?;
        let done = self
            .move_head(new, vm)
            .and_then(|()| own.rename(INDEX_LOCK, "index").map_err(e));
        if done.is_err() {
            let _ = own.remove(INDEX_LOCK);
        }
        done
    }

    /// Whether nobody's git holds what [`CloneGit::write_back`] writes: for who changes
    /// the files first.
    pub fn is_free(&self, vm: Vm) -> Result<(), String> {
        let own = self.own.as_ref().unwrap_or(&self.git);
        free(own, &self.own_path, INDEX_LOCK, vm)?;
        let Some(name) = self.head.strip_prefix("ref: ") else {
            return free(own, &self.own_path, "HEAD.lock", vm);
        };
        let (folder, last) = name.rsplit_once('/').unwrap_or(("", name));
        match self.git.walk(Path::new(folder)) {
            Ok(dir) => free(
                &dir,
                &self.git_path.join(folder),
                &format!("{last}.lock"),
                vm,
            ),
            // (Its ref is packed.)
            Err(_) => Ok(()),
        }
    }

    /// After git on the host wrote files into the working tree (a reset): have
    /// them be what they are to the guest ([`blind`]).
    pub fn fit_work_tree(&self) -> Result<(), String> {
        if blind_to_modes() {
            fit_files(&self.repo()?, &self.tree, self.links, self.modes)?;
        }
        Ok(())
    }

    /// Take back in the host's index what [`settle`] changed there and no commit
    /// took: the clone's own git sees these files itself, and git on the host
    /// refuses to write over a file it was told to take as it is (a reset).
    pub fn unsettle(&self) -> Result<(), String> {
        if self.settled.is_empty() {
            return Ok(());
        }
        let e = |e: git2::Error| format!("its index: {e}");
        let mut index = git2::Index::open(&self.dir.path().join("index")).map_err(e)?;
        for (was, set) in &self.settled {
            let now = path_of(&set.path).and_then(|p| index.get_path(&p, 0));
            if now.is_some_and(|now| {
                (now.mode, now.id, now.flags, now.mtime) == (set.mode, set.id, set.flags, set.mtime)
            }) {
                index.add(was).map_err(e)?;
            }
        }
        index.write().map_err(e)
    }

    /// Have the clone's branch, or its detached HEAD, hold `new`, if it is as it
    /// was read, while the agent runs its index too.
    fn move_head(&self, new: Oid, vm: Vm) -> Result<(), String> {
        let e = |e: std::io::Error| format!("writing to its .git: {e}");
        let own = self.own.as_ref().unwrap_or(&self.git);
        // (What git notes in the index of files it looked at is no change.)
        let head_same = || {
            let now = own.read("HEAD", SMALL).unwrap_or_default();
            let now = String::from_utf8_lossy(&now).trim().to_string();
            now.replacen("ref:", "", 1).trim() == self.head.replacen("ref:", "", 1).trim()
                && (matches!(vm, Vm::Down(_)) || self.index_is_as_read(own))
        };
        let locked = |dir: &Dir, at: &Path, name: &str, same: &dyn Fn() -> bool| {
            let file = format!("{name}.lock");
            lock(dir, at, &file, format!("{new}\n").as_bytes(), vm)?;
            let done = match same() {
                true => dir.rename(&file, name).map_err(e),
                false => Err("the agent changed it meanwhile".to_string()),
            };
            if done.is_err() {
                let _ = dir.remove(&file);
            }
            done
        };
        let Some(name) = self.head.strip_prefix("ref: ") else {
            return locked(own, &self.own_path, "HEAD", &head_same);
        };
        let mut dir = self.git.walk(Path::new("")).map_err(e)?;
        let parts: Vec<&str> = name.split('/').collect();
        let (last, folders) = parts.split_last().ok_or("its HEAD names no branch")?;
        for f in folders {
            dir = dir.make_dir(f).map_err(e)?;
        }
        let at = self.git_path.join(folders.join("/"));
        locked(&dir, &at, last, &|| {
            head_same()
                && read_refs(&self.git, &Budget::save())
                    .is_ok_and(|(refs, _)| refs.get(name) == self.refs.get(name))
        })
    }
}

/// Whether git on this system can't see links in a clone as its guest has them:
/// on Windows, where they are kept as WSL keeps them.
fn blind() -> bool {
    #[cfg(test)]
    if BLIND.get() {
        return true;
    }
    cfg!(windows)
}

/// Whether it can't see there which files may be run: on macOS too, where the
/// guest's modes are kept beside the files' own.
fn blind_to_modes() -> bool {
    blind() || cfg!(target_os = "macos")
}

/// `GIT_INDEX_ENTRY_VALID`: git takes the file for unchanged, unread.
const VALID: u16 = 0x8000;

/// Call `f` with each file and link of `index` (not one of a conflict), the folder
/// of `tree` it is in, its name there, and whether git on this system may not see
/// all of it ([`Dir::hidden`]). A folder is listed once, however often the index
/// comes back to it from the folders in it; `in_time` ends it.
fn each_file(
    index: &git2::Index,
    tree: &Dir,
    in_time: &dyn Fn() -> Result<(), String>,
    mut f: impl FnMut(git2::IndexEntry, &Dir, &OsStr, bool) -> Result<(), String>,
) -> Result<(), String> {
    let mut above = None;
    let mut dir = None;
    // Not the folders themselves: they are open while they are kept.
    let mut listed: HashMap<PathBuf, Option<HashSet<OsString>>> = HashMap::new();
    for entry in index.iter() {
        in_time()?;
        let file = matches!(entry.mode, FILE | EXEC | LINK) && (entry.flags >> 12) & 3 == 0;
        let Some(path) = path_of(&entry.path).filter(|_| file) else {
            continue;
        };
        let (Some(folder), Some(name)) = (path.parent(), path.file_name()) else {
            continue;
        };
        if above.as_deref() != Some(folder) {
            dir = tree.walk(folder).ok();
            above = Some(folder.to_path_buf());
            if let (Some(dir), false) = (&dir, listed.contains_key(folder)) {
                #[cfg(all(test, unix))]
                tests::LISTED.set(tests::LISTED.get() + 1);
                listed.insert(folder.to_path_buf(), dir.hidden().unwrap_or_default());
            }
        }
        if let Some(dir) = &dir {
            let hidden = listed.get(folder).and_then(|h| h.as_ref());
            let more = hidden.is_none_or(|h| h.contains(name));
            f(entry, dir, name, more)?;
        }
    }
    Ok(())
}

/// Git's mode of a file its owner may run, or not, or that has no mode (`runs`),
/// and that git had as `was`. `off`: also a file that may not be run any more.
fn mode_of(runs: Option<bool>, was: u32, off: bool) -> u32 {
    match runs {
        Some(true) => EXEC,
        Some(false) if off || was != EXEC => FILE,
        _ if was == EXEC => EXEC,
        _ => FILE,
    }
}

/// Tell the host's index in `at` what the working tree `tree` really holds where
/// git on Windows can't see it: a link the guest made is an empty file to git, or
/// one it can't open, which ended every look and save. Each becomes an entry that
/// says where it leads and that git takes as it is; compared with HEAD it shows
/// as what it is. So does a file whose mode the guest changed ([`mode_of`] with
/// `off`; `None`: the user's git has no use for modes).
/// Returns the entries as they were and as they are now, for
/// [`CloneGit::unsettle`].
fn settle(
    at: &Path,
    tree: &Dir,
    off: Option<bool>,
    budget: &Budget,
) -> Result<Vec<(git2::IndexEntry, git2::IndexEntry)>, String> {
    let e = |e: git2::Error| format!("its index: {e}");
    let repo = git2::Repository::open(at).map_err(e)?;
    // (One that can't be read is for git to name, where it needs it.)
    let Ok(mut index) = repo.index() else {
        return Ok(Vec::new());
    };
    let mut done = Vec::new();
    each_file(
        &index,
        tree,
        &|| budget.in_time(),
        |entry, dir, name, more| {
            if !more && cfg!(windows) {
                return Ok(());
            }
            let mut new = copy_of(&entry);
            match dir.kind(name) {
                Ok(Kind::Link) if blind() => {
                    // (One that can't be read is for the commit to name.)
                    let Ok(to) = dir.read_link(name) else {
                        return Ok(());
                    };
                    new.mode = LINK;
                    new.id = repo.blob(&to).map_err(e)?;
                    new.flags |= VALID;
                }
                Ok(Kind::File { exec }) if entry.mode != LINK => {
                    let Some(off) = off else {
                        return Ok(());
                    };
                    // (Else the host's own mode counts.)
                    let runs = match more {
                        true => dir.executable(name).unwrap_or_default(),
                        false => Some(exec),
                    };
                    new.mode = mode_of(runs, entry.mode, off);
                    if new.mode == entry.mode {
                        return Ok(());
                    }
                }
                _ => return Ok(()),
            }
            done.push((entry, new));
            Ok(())
        },
    )?;
    for (_, new) in &done {
        index.add(new).map_err(e)?;
    }
    if !done.is_empty() {
        index.write().map_err(e)?;
    }
    Ok(done)
}

/// Finish the files of the new clone `cloned` for its guest where git on this
/// system could not ([`blind`]), and say so in the clone's settings. What the
/// volume can't keep (FAT) stays as git made it.
pub(crate) fn fit_for_guest(cloned: &git2::Repository) -> Result<(), String> {
    let Some(root) = cloned.workdir().filter(|_| blind()) else {
        return Ok(());
    };
    let failed = |e: std::io::Error| format!("the clone could not be opened: {e}");
    let tree = Dir::open(root).map_err(failed)?;
    let git = tree.dir(".git").map_err(failed)?;
    const PROBE: &str = "nanosb-probe";
    let links = git.make_link(PROBE, b"x").is_ok();
    let _ = git.remove(PROBE);
    let modes = git
        .create(PROBE, b"")
        .and_then(|()| git.set_executable(PROBE, true));
    let _ = git.remove(PROBE);
    let (links, modes) = fit_files(cloned, &tree, links, modes.is_ok())?;
    let own = cloned
        .config()
        .and_then(|c| c.open_level(git2::ConfigLevel::Local));
    own.and_then(|mut c| {
        c.set_bool("core.symlinks", links)?;
        c.set_bool("core.filemode", modes)
    })
    .map_err(|e| format!("the clone's settings could not be written: {e}"))
}

/// Have the files of `tree`, as git on this system wrote them from the index of
/// `repo`, be what they are to the guest: with `links` a file with a link's
/// target in it becomes the link, with `modes` the files git has as executable
/// are, and the others are not. Returns for each whether all of it is so.
fn fit_files(
    repo: &git2::Repository,
    tree: &Dir,
    mut links: bool,
    mut modes: bool,
) -> Result<(bool, bool), String> {
    let index = repo.index().map_err(|e| format!("its index: {e}"))?;
    let (give_links, give_modes) = (links, modes);
    each_file(&index, tree, &in_time, |entry, dir, name, more| {
        if !matches!(dir.kind(name), Ok(Kind::File { .. })) {
            return Ok(());
        }
        if entry.mode != LINK {
            let runs = entry.mode == EXEC;
            // (A file without a mode is one that may not be run.)
            let right = !give_modes
                || !(runs || more || !cfg!(windows))
                || dir.executable(name).unwrap_or_default().unwrap_or(false) == runs;
            modes &= right || dir.set_executable(name, runs).is_ok();
            return Ok(());
        }
        let to = repo.find_blob(entry.id).map_err(|e| e.to_string())?;
        let to = to.content();
        // (Anything else is the agent's.)
        if give_links && dir.read(name, SMALL).is_ok_and(|text| text == to) {
            let done = dir.remove(name).and_then(|()| dir.make_link(name, to));
            if done.is_err() {
                links = false;
                let shown = name.to_string_lossy();
                dir.create(name, to)
                    .map_err(|e| format!("{shown} could not be written: {e}"))?;
            }
        }
        Ok(())
    })?;
    Ok((links, modes))
}

/// Whether the settings of the clone with the git directory `git` turn `core.<name>`
/// off: `symlinks`, it was made with its links as files; `filemode`, it keeps no
/// modes. They are the agent's, and not opened as settings: these two say only
/// how its own files are read.
fn turned_off(git: &Dir, name: &str) -> bool {
    let text = git.read("config", SMALL).unwrap_or_default();
    let text = String::from_utf8_lossy(&text).to_lowercase();
    let mut core = false;
    let mut off = false;
    for line in text.lines().map(str::trim) {
        if line.starts_with('[') {
            core = line.starts_with("[core]");
        } else if let Some((key, value)) = line.split_once('=').filter(|_| core) {
            if key.trim() == name {
                off = matches!(value.trim(), "false" | "no" | "off" | "0");
            }
        }
    }
    off
}

fn copy_of(e: &git2::IndexEntry) -> git2::IndexEntry {
    git2::IndexEntry {
        path: e.path.clone(),
        ..*e
    }
}

/// Put `path` in `index`.
/// With the size and time of the file as `seen`, if git is not to look into it.
pub(crate) fn add(
    index: &mut git2::Index,
    path: &[u8],
    mode: u32,
    id: Oid,
    seen: Option<&std::fs::Metadata>,
) -> Result<(), String> {
    let shown = String::from_utf8_lossy(path);
    let time = seen
        .and_then(|m| m.modified().ok())
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|t| git2::IndexTime::new(t.as_secs() as i32, t.subsec_nanos()));
    let entry = git2::IndexEntry {
        ctime: git2::IndexTime::new(0, 0),
        mtime: time.unwrap_or(git2::IndexTime::new(0, 0)),
        dev: 0,
        ino: 0,
        mode,
        uid: 0,
        gid: 0,
        file_size: seen.map_or(0, |m| m.len() as u32),
        id,
        flags: 0,
        flags_extended: 0,
        path: path.strip_suffix(b"/").unwrap_or(path).to_vec(),
    };
    index
        .add(&entry)
        .map_err(|e| format!("adding {shown}: {e}"))
}

/// Whether `.gitattributes` gives the file at `rel` to Git LFS.
pub(crate) fn is_lfs(repo: &git2::Repository, rel: &Path) -> bool {
    let filter = repo.get_attr_bytes(rel, "filter", git2::AttrCheckFlags::FILE_THEN_INDEX);
    filter.ok().flatten() == Some(b"lfs")
}

#[cfg(unix)]
pub(crate) fn path_of(bytes: &[u8]) -> Option<PathBuf> {
    use std::os::unix::ffi::OsStrExt;
    Some(PathBuf::from(OsStr::from_bytes(bytes)))
}

#[cfg(windows)]
pub(crate) fn path_of(bytes: &[u8]) -> Option<PathBuf> {
    std::str::from_utf8(bytes).ok().map(PathBuf::from)
}

/// The relative path `to` seen from `from`, both in the clone; `None` when it
/// is not in there.
fn resolve(from: &Path, to: &str) -> Option<PathBuf> {
    use std::path::Component;
    let mut at: Vec<&OsStr> = Vec::new();
    for (part, first) in from
        .components()
        .map(|c| (c, true))
        .chain(Path::new(to).components().map(|c| (c, false)))
    {
        match part {
            Component::Normal(n) => at.push(n),
            Component::ParentDir => {
                at.pop()?;
            }
            Component::CurDir => {}
            // An absolute `to`, which the guest wrote.
            _ if !first => return None,
            _ => {}
        }
    }
    Some(at.iter().collect())
}

/// The agent's extra worktrees, by `.git/worktrees`. Each says where it is by
/// its path in the guest: it is in the clone if the end of that path is, and
/// leads back.
fn find_worktrees(tree: &Dir, git: &Dir) -> Result<Vec<(String, Option<PathBuf>)>, String> {
    let Some(all) = optional("worktrees", git.dir("worktrees"))? else {
        return Ok(Vec::new());
    };
    let mut out = Vec::new();
    let names = all
        .names_up_to(up_to(WORKTREES as u64) as usize)
        .map_err(|e| over_a_limit(format!("its git worktrees: {e}")))?;
    for name in names {
        let shown = name.to_string_lossy().into_owned();
        let Ok(text) = all.dir(&name).and_then(|d| d.read("gitdir", WORKTREE_PATH)) else {
            continue;
        };
        let text = String::from_utf8_lossy(&text).trim().to_string();
        let leads_back = |rel: &Path| {
            let back = format!("/.git/worktrees/{shown}");
            tree.walk(rel)
                .and_then(|d| d.read(".git", WORKTREE_PATH))
                .is_ok_and(|t| String::from_utf8_lossy(&t).trim().ends_with(&back))
        };
        let from = Path::new(".git").join("worktrees").join(&name);
        let place = match text.starts_with("..") {
            true => resolve(&from, &text),
            false => Some(PathBuf::from(&text)),
        };
        let parts: Vec<&OsStr> = place
            .iter()
            .filter_map(|p| p.parent())
            .flat_map(|p| p.components())
            .filter_map(|c| match c {
                std::path::Component::Normal(n) => Some(n),
                _ => None,
            })
            .collect();
        let rel = (0..parts.len().min(WORKTREE_PARTS))
            .map(|n| parts[n..].iter().collect::<PathBuf>())
            .find(|rel| leads_back(rel));
        out.push((shown, rel));
    }
    Ok(out)
}

/// `$Id: …$`, which git fills in when it checks a file out, as `$Id$`.
fn without_ident(bytes: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(bytes.len());
    let mut rest = bytes;
    while let Some(at) = rest.windows(4).position(|w| w == b"$Id:") {
        let end = rest[at + 4..]
            .iter()
            .position(|b| matches!(b, b'$' | b'\n'))
            .map(|n| at + 4 + n)
            .filter(|n| rest[*n] == b'$');
        match end {
            Some(end) => {
                out.extend(&rest[..at]);
                out.extend(b"$Id$");
                rest = &rest[end + 1..];
            }
            None => {
                out.extend(&rest[..at + 4]);
                rest = &rest[at + 4..];
            }
        }
    }
    out.extend(rest);
    out
}

/// The user's own settings that say how files are read, from their
/// repository and their account.
#[derive(Debug, Clone)]
struct Settings {
    /// `input` or `false`. Never `true`: what the host writes into a clone has
    /// the line ends of the guest that reads it, LF.
    autocrlf: String,
    file_mode: bool,
    /// Off: a link is a file with its target in it.
    symlinks: bool,
    /// Their global list of ignored files.
    excludes: Option<String>,
}

impl Settings {
    fn of(source: Option<&UserRepo>) -> Self {
        let config = source
            .and_then(|s| s.open().ok())
            .and_then(|r| r.config().ok())
            .or_else(|| git2::Config::open_default().ok());
        let config = config.and_then(|mut c| c.snapshot().ok());
        let text = |name: &str| {
            let value = config.as_ref()?.get_string(name).ok()?;
            Some(value.trim().to_lowercase())
        };
        Self {
            autocrlf: match text("core.autocrlf").as_deref() {
                Some("input" | "true" | "yes" | "on" | "1") => "input",
                _ => "false",
            }
            .to_string(),
            // (Off in every repository on Windows: no one's choice.)
            file_mode: cfg!(windows)
                || config
                    .as_ref()
                    .and_then(|c| c.get_bool("core.filemode").ok())
                    .unwrap_or(true),
            symlinks: config
                .as_ref()
                .and_then(|c| c.get_bool("core.symlinks").ok())
                .unwrap_or(true),
            excludes: config
                .as_ref()
                .and_then(|c| c.get_path("core.excludesfile").ok())
                .map(|p| slashes(&p))
                .filter(|p| !p.contains('\n')),
        }
    }
}

/// `value` as a setting's.
fn quoted(value: &str) -> String {
    format!("\"{}\"", value.replace('\\', "\\\\").replace('"', "\\\""))
}

/// The settings of the host's git directory.
/// Whether a `.gitattributes` below the top of the clone (as its index, the
/// host's copy at `index`, lists them) gives files to Git LFS. Read by handle,
/// at most 200 of them.
fn nested_lfs(index: &Path, tree: &Dir) -> bool {
    let Ok(index) = git2::Index::open(index) else {
        return false;
    };
    index
        .iter()
        .filter(|e| e.path.ends_with(b"/.gitattributes"))
        .take(200)
        .filter_map(|e| path_of(&e.path))
        .any(|p| {
            tree.parent(&p)
                .and_then(|(d, name)| d.read(name, SMALL))
                .is_ok_and(|t| t.windows(10).any(|w| w == b"filter=lfs"))
        })
}

fn config(
    git: &Dir,
    clone: &Path,
    user: &Settings,
    links: bool,
    nested: bool,
) -> Result<String, String> {
    // A project with files in Git LFS: see BY_SIZE_AND_TIME. The top
    // `.gitattributes`, a nested one in its index, or one a new clone found
    // (`give_lfs_contents` sets it in the clone's own settings).
    let root = Dir::open(clone);
    let says = |d: &Dir, name: &str, what: &[u8]| {
        d.read(name, SMALL)
            .is_ok_and(|t| t.windows(what.len()).any(|w| w == what))
    };
    let lfs = nested
        || root.is_ok_and(|d| {
            says(&d, ".gitattributes", b"filter=lfs")
                || d.dir(".git")
                    .is_ok_and(|g| says(&g, "config", b"checkStat = minimal"))
        });
    let clone = std::path::absolute(clone).map_err(|e| format!("{}: {e}", clone.display()))?;
    let clone = slashes(&clone);
    if clone.contains('\n') {
        return Err("its folder has a line break in its name".to_string());
    }
    let clone = quoted(&clone);
    let mut own = String::new();
    if let Some(file) = &user.excludes {
        own.push_str(&format!("\texcludesFile = {}\n", quoted(file)));
    }
    if lfs {
        own.push_str("\tcheckStat = minimal\n\ttrustctime = false\n");
    }
    // As git finds out for itself in a new repository.
    let ignore_case = git.kind("hEaD").is_ok();
    Ok(format!(
        "[core]\n\trepositoryformatversion = 0\n\tbare = false\n\tfilemode = {}\n\
         \tworktree = {clone}\n\tignorecase = {ignore_case}\n\tprecomposeunicode = {}\n\
         \tsymlinks = {}\n\tautocrlf = {}\n\teol = lf\n\tlongpaths = true\n{own}\tfsmonitor = false\n\tuntrackedCache = false\n\
         \tsparseCheckout = false\n\tlogAllRefUpdates = false\n\
         \tcommitGraph = false\n\tmultiPackIndex = false\n\
         [diff]\n\tignoreSubmodules = all\n[submodule]\n\trecurse = false\n\
         [gc]\n\tauto = 0\n[maintenance]\n\tauto = false\n",
        user.file_mode && !blind_to_modes(),
        cfg!(target_os = "macos"),
        links && !blind(),
        user.autocrlf,
    ))
}

/// The refs in `git`, but links to other refs, and those git would not write.
/// `refs/replace` makes git show other content than was committed: left out.
fn read_refs(git: &Dir, budget: &Budget) -> Result<(BTreeMap<String, Oid>, Vec<String>), String> {
    let mut refs = BTreeMap::new();
    let mut odd = Vec::new();
    let mut take = |name: String, id: &str| {
        if name.starts_with("refs/replace/") {
            return;
        }
        let valid = name.starts_with("refs/") && git2::Reference::is_valid_name(&name);
        match Oid::from_str(id) {
            Ok(oid) if valid && is_hex(id, 40) => {
                refs.insert(name, oid);
            }
            _ => odd.push(name),
        }
    };
    let packed =
        optional("packed-refs", git.read("packed-refs", up_to(REFS_MAX)))?.unwrap_or_default();
    for line in String::from_utf8_lossy(&packed).lines() {
        budget.spend(1)?;
        if line.starts_with(['#', '^']) || line.is_empty() {
            continue;
        }
        let (id, name) = line.split_once(' ').unwrap_or(("", line));
        take(name.trim().to_string(), id);
    }
    if optional("reftable", git.kind("reftable"))?.is_some() {
        return Err("it keeps its branches in a format the host can't read".to_string());
    }
    if optional("refs", git.dir("refs"))?.is_none() {
        return Ok((refs, odd));
    }
    // By their paths: an open one each would be more than a program may have.
    let mut todo = vec!["refs".to_string()];
    while let Some(at) = todo.pop() {
        if at.len() > 1024 {
            return Err("its branches are nested too deep".to_string());
        }
        let dir = match optional(&at, git.walk(Path::new(&at)))? {
            Some(dir) => dir,
            None => continue,
        };
        for file in budget.names(&at, &dir)? {
            // (Their number is spent; each is a file to open.)
            budget.spend(0)?;
            let name = format!("{at}/{}", file.to_string_lossy());
            match dir.kind(&file) {
                Ok(Kind::Dir) => todo.push(name),
                Ok(_) if name.ends_with(".lock") => {}
                Ok(_) => {
                    let id = dir.read(&file, REF_MAX).map_err(|e| why(&name, &e))?;
                    let id = String::from_utf8_lossy(&id).trim().to_string();
                    if !id.starts_with("ref:") {
                        take(name, &id);
                    }
                }
                // Removed since it was listed.
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => return Err(why(&name, &e)),
            }
        }
    }
    Ok((refs, odd))
}

/// Make the clone's objects readable in the host's git directory `at`: with
/// `source` (the objects of the project's repository) by taking over those it
/// lacks, else by reading them where they are. Refused when any of them is
/// kept elsewhere. Returns the loose ones taken over.
fn take_objects(
    git: &Dir,
    git_path: &Path,
    at: &Path,
    source: Option<&Path>,
    budget: &Budget,
) -> Result<HashSet<String>, String> {
    let made = |e: std::io::Error| format!("the host's copy of its .git: {e}");
    let mut taken = HashSet::new();
    let objects = git.dir("objects").map_err(|e| why("objects", &e))?;
    if let Some(info) = optional("objects/info", objects.dir("info"))? {
        let file = optional("objects/info/alternates", info.read("alternates", SMALL))?;
        let theirs = source.and_then(|s| std::fs::read(s.join("info/alternates")).ok());
        // Those of the project's own repository are read there.
        if file.is_some_and(|f| !f.trim_ascii().is_empty() && Some(f) != theirs) {
            return Err(problem(
                Problem::Untouchable,
                "its .git keeps objects in another place, so git was not run on it",
            ));
        }
    }
    for name in budget.names("objects", &objects)? {
        let shown = name.to_string_lossy().into_owned();
        let pack = shown == "pack";
        if !pack && !is_hex(&shown, 2) {
            continue;
        }
        let what = format!("objects/{shown}");
        let dir = objects.dir(&name).map_err(|e| why(&what, &e))?;
        // Only looked at, where they are: a single one says nothing.
        if source.is_none() && !pack {
            continue;
        }
        for file in budget.names(&what, &dir)? {
            let f = file.to_string_lossy().into_owned();
            let ours = match pack {
                true => f.starts_with("pack-") && (f.ends_with(".pack") || f.ends_with(".idx")),
                false => is_hex(&f, 38),
            };
            if !ours {
                continue;
            }
            match dir.kind(&file) {
                Ok(Kind::File { .. }) => {}
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
                Err(e) => return Err(why(&what, &e)),
                Ok(_) => return Err(why(&what, &std::io::ErrorKind::InvalidInput.into())),
            }
            let Some(source) = source else { continue };
            // Named after their content: the project's own is the same one,
            // unless it is damaged.
            let size = std::fs::metadata(source.join(&shown).join(&f)).map(|m| m.len());
            let ours = dir.file(&file).and_then(|f| f.metadata()).map(|m| m.len());
            if size.is_ok_and(|n| ours.is_ok_and(|m| m == n)) {
                continue;
            }
            let to = at.join("objects").join(&shown);
            std::fs::create_dir_all(&to).map_err(made)?;
            match dir.copy_out(&file, &to.join(&f), up_to(PACK_MAX)) {
                Ok(()) => {
                    if !pack {
                        taken.insert(format!("{shown}/{f}"));
                    }
                }
                // Packed since it was listed: it is in a pack that is not. The
                // fetch says so, and the next one has it.
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => return Err(why(&what, &e)),
            }
        }
    }
    let from = match source {
        Some(s) => s.to_path_buf(),
        None => std::path::absolute(git_path).map_err(made)?.join("objects"),
    };
    std::fs::write(
        at.join("objects/info/alternates"),
        format!("{}\n", slashes(&from)),
    )
    .map_err(made)?;
    Ok(taken)
}

/// Give the object files of `clone`, or of the clones in it, that have another
/// name somewhere a content of their own ([`Dir::make_own`]). Returns how many
/// had one. What is not as git makes it is passed over: it is no file of the
/// user's.
pub fn own_files(clone: &Path, done: &dyn Fn(usize)) -> std::io::Result<usize> {
    // Limits as for a save: a clone of an older version is the agent's too.
    let until = Instant::now() + Duration::from_secs(up_to(600).min(1 << 30));
    let late = || match Instant::now() > until {
        true => Err(std::io::Error::other(over_a_limit("it took too long"))),
        false => Ok(()),
    };
    let root = Dir::open(clone)?;
    let mut gits: Vec<Dir> = root.dir(".git").into_iter().collect();
    for name in root.names_up_to(100_000)? {
        if name != ".git" {
            gits.extend(root.dir(&name).and_then(|d| d.dir(".git")));
        }
    }
    let mut n = 0;
    let mut looked = 0;
    for git in gits {
        let Ok(objects) = git.dir("objects") else {
            continue;
        };
        for two in objects.names_up_to(10_000)? {
            let Ok(dir) = objects.dir(&two) else {
                continue;
            };
            for file in dir.names_up_to(1_000_000)? {
                late()?;
                match dir.make_own_up_to(&file, up_to(PACK_MAX)) {
                    Ok(own) => n += usize::from(own),
                    Err(e) if is_refusal(&e) => {}
                    Err(e) => return Err(e),
                }
                looked += 1;
                if looked % 1000 == 0 {
                    done(looked);
                }
            }
        }
    }
    // Any other file with another name: an agent may have linked one to an
    // object file while that was the project's too.
    let mut todo = vec![PathBuf::new()];
    while let Some(at) = todo.pop() {
        let Ok(dir) = root.walk(&at) else { continue };
        for name in dir.names_up_to(1_000_000)? {
            late()?;
            let inner = at.join(&name);
            match dir.kind(&name) {
                Ok(Kind::Dir) if name != ".git" => todo.push(inner),
                Ok(Kind::File { .. }) => match dir.make_own_up_to(&name, up_to(FILE_MAX)) {
                    Ok(own) => n += usize::from(own),
                    Err(e) if is_refusal(&e) || e.kind() == std::io::ErrorKind::NotFound => {}
                    Err(e) => return Err(e),
                },
                _ => {}
            }
            looked += 1;
            if looked % 1000 == 0 {
                done(looked);
            }
        }
    }
    Ok(n)
}

/// The URL of the remote `origin` of the repository at `place`, as the agent may
/// have changed it.
pub fn origin_of(place: &Place) -> Option<String> {
    let git = place.open().ok()?.git;
    let text = git.read("config", SMALL).ok()?;
    let text = String::from_utf8_lossy(&text).into_owned();
    let mut inside = false;
    for line in text.lines().map(str::trim) {
        if line.starts_with('[') {
            inside = line == "[remote \"origin\"]";
        } else if let (true, Some((key, value))) = (inside, line.split_once('=')) {
            if key.trim().eq_ignore_ascii_case("url") {
                let value = value.trim().trim_matches('"');
                return Some(value.replace("\\\\", "\\"));
            }
        }
    }
    None
}

/// Add to the clone's `.git/info/exclude`, in the repository at `rel` in it,
/// what `add` makes of it (`None`: nothing). By handle: the agent may have made
/// a link of it.
pub fn edit_exclude(
    clone: &Path,
    rel: &Path,
    add: impl FnOnce(String) -> Option<String>,
) -> std::io::Result<()> {
    let git = Dir::open(clone)?.walk(rel)?.dir(".git")?;
    let info = git.make_dir("info")?;
    let was = match info.read("exclude", SMALL) {
        Ok(b) => String::from_utf8_lossy(&b).into_owned(),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(e) => return Err(e),
    };
    let Some(text) = add(was) else {
        return Ok(());
    };
    let tmp = format!("exclude.nanosb{}", std::process::id());
    let _ = info.remove(&tmp);
    info.create(&tmp, text.as_bytes())?;
    info.rename(&tmp, "exclude")
}

#[cfg(test)]
thread_local! {
    /// A test has git on this system see as little as on Windows.
    static BLIND: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

#[cfg(all(test, unix))]
#[path = "clone_git_tests.rs"]
mod tests;
