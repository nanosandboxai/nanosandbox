//! An `origin` that is a folder on this computer.
//!
//! Git takes a path or a `file://` address for one, and a push to it runs what
//! that repository's hooks and settings say. So none goes to one that a sandbox
//! can write to. One in a folder that a sandbox had is looked at first: it may
//! have no hook that a push runs, and only settings that are known to run nothing
//! ([`runs_nothing`]). A setting that nobody here knows is refused, so a new one
//! of git's is too.

use std::ffi::{OsStr, OsString};
use std::path::{Component, Path, PathBuf};

use nanosb_platform::fs::path_file_id;
use nanosb_platform::sys::with_one_separator;

/// `origin`, as the settings of the repository at `tree` have it, for another
/// repository: git means `../app.git` from the one it runs in.
pub fn for_another(origin: &str, tree: &Path) -> String {
    let first = Path::new(origin).components().next();
    match first {
        Some(Component::ParentDir | Component::CurDir) => {
            plain(&tree.join(origin)).to_string_lossy().into_owned()
        }
        _ => origin.to_string(),
    }
}

/// `path` without `.` and `..`, by its text alone: nothing in a folder on the
/// way can make it another one.
fn plain(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for part in path.components() {
        match part {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            part => out.push(part),
        }
    }
    out
}

/// The folders that git may take `address` for in the repository at `base`; none:
/// it is on another computer, or for a program of the user's. `homes`: where `~`
/// is. `Err`: it can't be told.
fn folders_of(
    address: &str,
    base: &Path,
    homes: &[PathBuf],
    windows: bool,
) -> Result<Vec<PathBuf>, String> {
    let drive = |s: &str| {
        let b = s.as_bytes();
        windows && b.len() > 1 && b[0].is_ascii_alphabetic() && b[1] == b':'
    };
    if let Some(rest) = address.strip_prefix("file://") {
        let rest = decoded(rest);
        let path = match rest.strip_prefix('/') {
            Some(at) if drive(at) => at.to_string(),
            Some(_) => rest,
            None if drive(&rest) => rest,
            None => format!("//{rest}"),
        };
        return Ok(vec![base.join(path)]);
    }
    let slash = |c: char| c == '/' || (windows && c == '\\');
    let (first, rest) = address.split_once(slash).unwrap_or((address, ""));
    // A colon before the first slash is a host's, or a scheme's.
    if first.contains(':') && !drive(address) {
        return Ok(Vec::new());
    }
    match first {
        "~" if !homes.is_empty() => Ok(homes.iter().map(|h| h.join(rest)).collect()),
        _ if first.starts_with('~') => Err(format!(
            "The app can't tell which folder {address} is. Write it as a full path"
        )),
        _ => Ok(vec![base.join(address)]),
    }
}

/// `%41` is `A`.
fn decoded(text: &str) -> String {
    let b = text.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < b.len() {
        let hex = |at: usize| b.get(at).and_then(|c| (*c as char).to_digit(16));
        match (b[i], hex(i + 1), hex(i + 2)) {
            (b'%', Some(a), Some(c)) => {
                out.push((a * 16 + c) as u8);
                i += 3;
            }
            (c, ..) => {
                out.push(c);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Where `path` really is, as far as it is there: also where a link leads that
/// has nothing at its end yet.
fn real(path: &Path) -> PathBuf {
    let mut path = path.to_path_buf();
    // (As many as systems follow.)
    for _ in 0..40 {
        let known = path
            .ancestors()
            .find_map(|a| Some((a, a.canonicalize().ok()?)));
        let Some((a, there)) = known else { break };
        let rest = path.strip_prefix(a).unwrap_or(Path::new(""));
        let mut names = rest.components();
        let next = names.next().map(|n| there.join(n));
        match next.and_then(|n| std::fs::read_link(n).ok()) {
            Some(to) => path = there.join(to).join(names.as_path()),
            None if rest.as_os_str().is_empty() => return nanosb_platform::path::simplify(&there),
            None => return nanosb_platform::path::simplify(&there.join(rest)),
        }
    }
    nanosb_platform::path::simplify(&path)
}

/// Whether `inner` is `outer` or in it, whatever they are called.
fn within(inner: &Path, outer: &Path) -> bool {
    let id = path_file_id(outer).ok();
    nanosb_platform::path::is_in(inner, outer)
        || (id.is_some() && inner.ancestors().any(|p| path_file_id(p).ok() == id))
}

/// `git` with these arguments in this folder, as a push from the app runs it: its
/// output, or why it failed.
pub type Git<'a> = &'a dyn Fn(&Path, &[&OsStr]) -> Result<Vec<u8>, String>;

/// A setting of a repository's own.
struct Setting {
    file: PathBuf,
    name: String,
    value: String,
}

/// The hooks that a push runs in the repository it goes to: what git's
/// `receive-pack` starts, and the clearing up after it. (Not those for a work tree
/// that it changes: see [`Runs::updates`].)
const HOOKS: &[&str] = &[
    "pre-receive",
    "update",
    "proc-receive",
    "post-receive",
    "post-update",
    "reference-transaction",
    "pre-auto-gc",
];

/// What a push to a repository on this computer runs, or reads its settings from.
struct Runs {
    /// Its git directories.
    dirs: Vec<PathBuf>,
    /// Its folders of hooks.
    hooks: Vec<PathBuf>,
    settings: Vec<Setting>,
    /// Files that its settings name as more of them, there or not.
    included: Vec<PathBuf>,
    /// The file that names repositories it takes objects from, and those.
    others: Option<(PathBuf, Vec<PathBuf>)>,
    /// Its work tree.
    tree: Option<PathBuf>,
    /// The file that has a push change the files of a work tree, its own or the
    /// user's settings. Which one, and what runs then, any of its work trees' own
    /// files may say.
    updates: Option<PathBuf>,
}

impl Runs {
    /// Of the repository whose git directory is at `at`, or the file that names it.
    fn of(at: &Path, git: Git) -> Result<Self, String> {
        let mut dir = OsString::from("--git-dir=");
        dir.push(at);
        let base = at.parent().unwrap_or(at);
        let ask = |args: &[&str]| {
            let mut all: Vec<&OsStr> = vec![&dir];
            all.extend(args.iter().map(OsStr::new));
            let said = git(base, &all)?;
            Ok::<_, String>(String::from_utf8_lossy(&said).into_owned())
        };
        // As this system spells a path: they are told to the user.
        let own_text = |path: &str| with_one_separator(PathBuf::from(path), cfg!(windows));
        let line = |args| Ok::<_, String>(own_text(ask(args)?.trim_end_matches(['\r', '\n'])));
        let own = line(&["rev-parse", "--absolute-git-dir"])?;
        // (Relative to where it is asked.)
        let common = base.join(line(&["rev-parse", "--git-common-dir"])?);
        let bare = ask(&["rev-parse", "--is-bare-repository"])?;
        let all = ask(&["config", "--list", "--show-scope", "--show-origin", "-z"])?;
        let mut settings = Vec::new();
        let mut updates = None;
        let mut parts = all.split('\0');
        while let (Some(scope), Some(file), Some(set)) = (parts.next(), parts.next(), parts.next())
        {
            let (name, value) = set.split_once('\n').unwrap_or((set, ""));
            let name = name.to_lowercase();
            let file = own.join(own_text(file.strip_prefix("file:").unwrap_or(file)));
            // (The last one counts.)
            if name == "receive.denycurrentbranch" {
                let yes = value.eq_ignore_ascii_case("updateInstead");
                updates = yes.then(|| file.clone());
            }
            // The user's own settings run on every push of theirs, and so do the
            // system's (of Apple's git some are of an "unknown" kind).
            let its = match scope {
                "local" | "worktree" => true,
                "system" | "global" | "command" => false,
                _ => within(&file, &own) || within(&file, &common),
            };
            if its {
                settings.push(Setting {
                    file,
                    name,
                    value: value.to_string(),
                });
            }
        }
        let mut hooks = vec![own.join("hooks"), common.join("hooks")];
        if settings.iter().any(|s| s.name == "core.hookspath") {
            // As git reads it, `~` and all; it means it from where a hook runs.
            let set = line(&["config", "--type=path", "--get", "core.hooksPath"])?;
            hooks.extend([&*own, base].map(|from| from.join(&set)));
        }
        hooks.dedup();
        let includes = settings.iter().filter(|s| {
            s.name == "include.path"
                || (s.name.starts_with("includeif.") && s.name.ends_with(".path"))
        });
        let mut included = Vec::new();
        for set in includes {
            let from = set.file.parent().unwrap_or(&own);
            let at = folders_of(&set.value, from, &homes(), cfg!(windows))?;
            // (One that looks like an address is a file's name here.)
            match at.is_empty() {
                true => included.push(from.join(&set.value)),
                false => included.extend(at),
            }
        }
        Ok(Self {
            others: others(&common.join("objects"))?,
            dirs: vec![own, common],
            hooks,
            settings,
            included,
            tree: (bare.trim() != "true").then(|| base.to_path_buf()),
            updates,
        })
    }

    /// Its hooks that a push would look for, whether git may run them or not.
    fn hook_files(&self) -> Result<Vec<PathBuf>, String> {
        let mut out = Vec::new();
        for dir in &self.hooks {
            for name in HOOKS {
                // (Windows' git takes one with this ending too.)
                for name in [name.to_string(), format!("{name}.exe")] {
                    let file = dir.join(name);
                    match file.symlink_metadata() {
                        Ok(_) => out.push(file),
                        Err(e) if missing(&e) => {}
                        Err(e) => return Err(format!("{} can't be read: {e}", file.display())),
                    }
                }
            }
        }
        Ok(out)
    }

    /// Why a push to it may run something of its own; `None`: it runs nothing.
    fn program(&self) -> Result<Option<String>, String> {
        if let Some(why) = self.unsafe_setting() {
            return Ok(Some(why));
        }
        if let Some((file, _)) = &self.others {
            return Ok(Some(format!(
                "{} names another repository, whose settings git would read too",
                file.display()
            )));
        }
        let hooks = self.hook_files()?;
        let hook = hooks.iter().find(|h| may_run(h));
        Ok(hook.map(|h| format!("git would run its hook {}", h.display())))
    }

    /// Why its settings, or the user's for it, may have a push run something.
    fn unsafe_setting(&self) -> Option<String> {
        if let Some(file) = &self.updates {
            return Some(format!(
                "a push would change the files of a work tree there (receive.denyCurrentBranch is updateInstead in {})",
                file.display()
            ));
        }
        let mut unknown = self
            .settings
            .iter()
            .filter(|s| !runs_nothing(&s.name, &s.value));
        unknown.next().map(Setting::may_run)
    }

    /// A setting that names something in one of `folders`: by a word of its value
    /// that is a path.
    fn leads_to(&self, folders: &[Folder]) -> Option<String> {
        let from = self.tree.as_ref().unwrap_or(&self.dirs[0]);
        let leads = |s: &&Setting| {
            let words = s
                .value
                .split(|c: char| c.is_whitespace() || "'\"=;|&()".contains(c));
            let paths = words.filter(|w| w.contains(['/', '\\']));
            paths.into_iter().any(|w| {
                let at = folders_of(w, from, &homes(), cfg!(windows)).unwrap_or_default();
                at.iter()
                    .any(|p| folders.iter().any(|f| within(&real(p), &f.at)))
            })
        };
        let mut unknown = self
            .settings
            .iter()
            .filter(|s| !runs_nothing(&s.name, &s.value));
        unknown.find(leads).map(Setting::may_run)
    }

    /// Which of `folders` something of it is in.
    fn folder<'a>(&self, folders: &'a [Folder]) -> Result<Option<&'a Folder>, String> {
        let hooks = self.hook_files()?;
        let files = self.settings.iter().map(|s| &s.file);
        let files = files.chain(&self.included).chain(&hooks);
        let files: Vec<PathBuf> = files.map(|f| real(f)).collect();
        let others = self.others.iter().flat_map(|(_, at)| at);
        let dirs = self.dirs.iter().chain(&self.hooks).chain(others);
        let dirs: Vec<PathBuf> = dirs.map(|d| real(d)).collect();
        Ok(folders.iter().find(|f| {
            files.iter().any(|p| within(p, &f.at))
                || dirs.iter().any(|p| within(p, &f.at) || within(&f.at, p))
        }))
    }

    /// One of `folders` that is a part of its work tree.
    fn part<'a>(&self, folders: &'a [Folder]) -> Option<&'a Folder> {
        let tree = real(self.tree.as_ref()?);
        folders.iter().find(|f| within(&f.at, &tree))
    }
}

impl Setting {
    fn may_run(&self) -> String {
        format!(
            "the app does not know that the setting {} in {} runs no program",
            self.name,
            self.file.display()
        )
    }
}

/// The file in the folder `objects` that names others to take objects from, with
/// what it names.
fn others(objects: &Path) -> Result<Option<(PathBuf, Vec<PathBuf>)>, String> {
    let file = objects.join("info").join("alternates");
    let text = match std::fs::read(&file) {
        Ok(text) => String::from_utf8_lossy(&text).into_owned(),
        Err(e) if missing(&e) => return Ok(None),
        Err(e) => return Err(format!("{} can't be read: {e}", file.display())),
    };
    let lines = text.lines().map(str::trim).filter(|l| !l.is_empty());
    let named: Vec<PathBuf> = lines.map(|l| objects.join(l.trim_matches('"'))).collect();
    Ok((!named.is_empty()).then_some((file, named)))
}

/// Whether git may run the hook at `path`: on Unix it has to be executable.
fn may_run(path: &Path) -> bool {
    let Ok(file) = path.metadata() else {
        return false;
    };
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        file.is_file() && file.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    file.is_file()
}

/// What a setting's value may be.
enum May {
    /// Yes or no, or one of these words.
    Be(&'static [&'static str]),
    Number,
    /// Text that git shows or writes, and runs nothing for.
    Say,
    /// Where a repository is, not an address that is given to a program (`x::y`).
    Lead,
}

/// Settings that run nothing on a push to the repository that has them: what git
/// and the tools beside it write there, and what people set for one repository.
/// The name, `*` for whatever is between the first dot and the last.
const KNOWN: &[(&str, May)] = &[
    ("branch.*", May::Say),
    ("color.*", May::Say),
    ("commit.gpgsign", May::Be(&[])),
    ("core.autocrlf", May::Be(&["input"])),
    ("core.bare", May::Be(&[])),
    ("core.checkstat", May::Be(&["default", "minimal"])),
    ("core.commitgraph", May::Be(&[])),
    ("core.compression", May::Number),
    ("core.eol", May::Be(&["lf", "crlf", "native"])),
    ("core.filemode", May::Be(&[])),
    ("core.fscache", May::Be(&[])),
    // (Yes: git's own.)
    ("core.fsmonitor", May::Be(&[])),
    ("core.hidedotfiles", May::Be(&["dotgitonly"])),
    ("core.ignorecase", May::Be(&[])),
    ("core.logallrefupdates", May::Be(&["always"])),
    ("core.longpaths", May::Be(&[])),
    ("core.multipackindex", May::Be(&[])),
    ("core.precomposeunicode", May::Be(&[])),
    ("core.preloadindex", May::Be(&[])),
    ("core.protecthfs", May::Be(&[])),
    ("core.protectntfs", May::Be(&[])),
    ("core.quotepath", May::Be(&[])),
    ("core.repositoryformatversion", May::Number),
    ("core.safecrlf", May::Be(&["warn"])),
    (
        "core.sharedrepository",
        May::Be(&[
            "group",
            "all",
            "world",
            "everybody",
            "umask",
            "2",
            "0660",
            "0664",
            "0666",
        ]),
    ),
    ("core.sparsecheckout", May::Be(&[])),
    ("core.sparsecheckoutcone", May::Be(&[])),
    ("core.splitindex", May::Be(&[])),
    ("core.symlinks", May::Be(&[])),
    ("core.trustctime", May::Be(&[])),
    ("core.untrackedcache", May::Be(&["keep"])),
    ("extensions.objectformat", May::Be(&["sha1", "sha256"])),
    ("extensions.refstorage", May::Be(&["files", "reftable"])),
    ("extensions.relativeworktrees", May::Be(&[])),
    ("extensions.worktreeconfig", May::Be(&[])),
    ("fetch.prune", May::Be(&[])),
    ("filter.lfs.required", May::Be(&[])),
    ("gc.auto", May::Number),
    ("gui.geometry", May::Say),
    ("gui.wmstate", May::Be(&["normal", "zoomed"])),
    ("http.postbuffer", May::Number),
    ("index.sparse", May::Be(&[])),
    ("init.defaultbranch", May::Say),
    (
        "lfs.*.access",
        May::Be(&["none", "basic", "private", "negotiate", "ntlm"]),
    ),
    ("lfs.*.locksverify", May::Be(&[])),
    ("lfs.repositoryformatversion", May::Number),
    ("maintenance.auto", May::Be(&[])),
    (
        "maintenance.strategy",
        May::Be(&["none", "gc", "geometric", "incremental"]),
    ),
    ("pull.ff", May::Be(&["only"])),
    ("pull.rebase", May::Be(&["merges", "interactive"])),
    ("push.autosetupremote", May::Be(&[])),
    (
        "push.default",
        May::Be(&["nothing", "current", "upstream", "simple", "matching"]),
    ),
    ("push.followtags", May::Be(&[])),
    ("receive.advertiseatomic", May::Be(&[])),
    ("receive.autogc", May::Be(&[])),
    (
        "receive.denycurrentbranch",
        May::Be(&["ignore", "warn", "refuse"]),
    ),
    (
        "receive.denydeletecurrent",
        May::Be(&["ignore", "warn", "refuse"]),
    ),
    ("receive.denydeletes", May::Be(&[])),
    ("receive.denynonfastforwards", May::Be(&[])),
    ("receive.fsckobjects", May::Be(&[])),
    ("receive.unpacklimit", May::Number),
    ("remote.*.fetch", May::Say),
    ("remote.*.gh-resolved", May::Say),
    ("remote.*.mirror", May::Be(&[])),
    ("remote.*.prune", May::Be(&[])),
    ("remote.*.push", May::Say),
    ("remote.*.pushurl", May::Lead),
    ("remote.*.tagopt", May::Say),
    ("remote.*.url", May::Lead),
    ("rerere.enabled", May::Be(&[])),
    ("submodule.*.active", May::Be(&[])),
    ("submodule.*.url", May::Lead),
    ("submodule.active", May::Say),
    ("user.email", May::Say),
    ("user.name", May::Say),
    ("user.signingkey", May::Say),
    ("user.useconfigonly", May::Be(&[])),
];

/// git-lfs' own, as it sets them: the user's git-lfs, not one of the repository's.
const LFS: &[(&str, &[&str])] = &[
    ("filter.lfs.clean", &["git-lfs clean -- %f"]),
    (
        "filter.lfs.smudge",
        &["git-lfs smudge -- %f", "git-lfs smudge --skip -- %f"],
    ),
    (
        "filter.lfs.process",
        &["git-lfs filter-process", "git-lfs filter-process --skip"],
    ),
];

/// Whether the setting `name` (lower case) with this value is known to run nothing
/// on a push to the repository that has it.
fn runs_nothing(name: &str, value: &str) -> bool {
    if let Some((_, values)) = LFS.iter().find(|(n, _)| *n == name) {
        return values.contains(&value);
    }
    if name == "lfs.url" {
        return ["https://", "http://"].iter().any(|s| value.starts_with(s));
    }
    let same = |known: &str| match known.split_once('*') {
        None => known == name,
        Some((first, last)) => {
            let rest = name.strip_prefix(first);
            let between = rest.and_then(|r| r.strip_suffix(last));
            between.is_some_and(|b| !b.is_empty())
        }
    };
    let Some((_, may)) = KNOWN.iter().find(|(known, _)| same(known)) else {
        return false;
    };
    match may {
        May::Be(words) => {
            const SWITCH: &[&str] = &["", "true", "false", "yes", "no", "on", "off", "1", "0"];
            let value = value.to_lowercase();
            SWITCH.iter().chain(*words).any(|w| *w == value)
        }
        May::Number => {
            let digits = value.strip_prefix('-').unwrap_or(value);
            let digits = digits
                .strip_suffix(['k', 'm', 'g', 'K', 'M', 'G'])
                .unwrap_or(digits);
            !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit())
        }
        May::Say => true,
        May::Lead => !value.contains("::"),
    }
}

/// A folder of the host's that a sandbox can write to.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Folder {
    at: PathBuf,
    /// The sandbox, or what else it is.
    of: String,
}

/// The folders of sandboxes.
#[derive(Debug, Default)]
pub struct Sandboxes {
    /// Of those that are there.
    have: Vec<Folder>,
    /// That one of the app's worked in, whatever became of it.
    had: Vec<Folder>,
}

impl Sandboxes {
    /// As far as it is known: of the app's own sandboxes, and of those of the
    /// command line and the terminal app that are there. `Err`: it can't be told.
    pub fn of(desktop: &Path) -> Result<Self, String> {
        let mut homes = vec![nanosb_host::supervisor::nanosb_home()];
        // (The app's data folder is in that one, but for tests.)
        homes.extend(desktop.parent().map(Path::to_path_buf));
        homes.dedup();
        let mut out = Self::default();
        for home in &homes {
            let sandboxes = home.join("sandboxes");
            for (name, dir) in sandboxes_in(&sandboxes)? {
                for at in shared_by(&name, &dir)? {
                    out.have.push(Folder {
                        at: real(&at),
                        of: format!("the sandbox {name} has"),
                    });
                }
            }
            for at in [sandboxes, home.join("clones"), home.join("volumes")] {
                out.have.push(Folder {
                    at: real(&at),
                    of: "sandboxes have".to_string(),
                });
            }
        }
        for at in sandbox::project::clones_roots() {
            out.have.push(Folder {
                at: real(&at),
                of: "sandboxes have".to_string(),
            });
        }
        for (name, at) in crate::folder_first::folders_of_records(desktop)? {
            let there = homes.iter().any(|h| {
                nanosb_protocol::dir_of(&h.join("sandboxes"), &name)
                    .symlink_metadata()
                    .is_ok()
            });
            if there {
                out.have.push(Folder {
                    at: real(&at),
                    of: format!("the sandbox {name} has"),
                });
            }
            out.had.push(Folder {
                at: real(&at),
                of: "a sandbox had".to_string(),
            });
        }
        for at in crate::folder_first::folders_ever(desktop)? {
            out.had.push(Folder {
                at: real(&at),
                of: "a sandbox had".to_string(),
            });
        }
        Ok(out)
    }

    /// Why nothing is pushed to the repository that git finds at `path`.
    fn refuse_at(&self, path: &Path, git: Git) -> Result<(), String> {
        let not = |f: &Folder| {
            format!(
                "it is in a folder that {} ({}), which can change what a push there runs",
                f.of,
                f.at.display()
            )
        };
        // Git takes no slash at the end, and the first of these that is one.
        let path: PathBuf = path.components().collect();
        for more in ["/.git", "", ".git/.git", ".git"] {
            let mut at = path.as_os_str().to_owned();
            at.push(more);
            let at = PathBuf::from(at);
            let places = [plain(&at), real(&at)];
            let found = |folders: &'_ [Folder]| {
                let found = folders
                    .iter()
                    .find(|f| places.iter().any(|p| within(p, &f.at)));
                found.cloned()
            };
            if let Some(folder) = found(&self.have) {
                return Err(not(&folder));
            }
            // A git directory, or a file that names one.
            let is_one = match at.symlink_metadata() {
                Ok(_) if at.is_file() => true,
                Ok(_) => at.join("HEAD").symlink_metadata().is_ok(),
                Err(e) if missing(&e) => false,
                Err(e) => return Err(format!("{} can't be read: {e}", at.display())),
            };
            if !is_one {
                continue;
            }
            let all = Runs::of(&at, git)
                .map_err(|e| format!("what a push there runs can't be told: {e}"))?;
            if let Some(folder) = all.folder(&self.have)? {
                return Err(not(folder));
            }
            let look = |folder: &Folder, why: String| {
                format!(
                    "{} {}, and {why}. Look at it: remove it if it is not yours, or push from the project's folder yourself",
                    folder.of,
                    folder.at.display()
                )
            };
            if let Some(folder) = found(&self.had).or(all.folder(&self.had)?.cloned()) {
                return match all.program()? {
                    Some(why) => Err(look(&folder, why)),
                    None => Ok(()),
                };
            }
            // Its hooks and settings are the user's; they may name what is not.
            let part = all.part(&self.have).or(all.part(&self.had));
            if let (Some(folder), Some(why)) = (part, all.unsafe_setting()) {
                return Err(look(folder, why));
            }
            for folders in [&self.have, &self.had] {
                if let Some(why) = all.leads_to(folders) {
                    return Err(format!(
                        "it leads to a folder of a sandbox, and {why}. Look at it, or push from the project's folder yourself"
                    ));
                }
            }
            return Ok(());
        }
        Ok(())
    }
}

/// Why nothing is pushed to one of `addresses` from the repository at `base`, by
/// the folders of the sandboxes of the app whose data is in `desktop`.
pub fn refuse(addresses: &[String], base: &Path, desktop: &Path, git: Git) -> Result<(), String> {
    let homes = homes();
    let mut sandboxes = None;
    for address in addresses {
        let shown = crate::pull_request::without_secrets(address);
        let not = |why: String| format!("Not pushed to {shown}: {why}.");
        for at in folders_of(address, base, &homes, cfg!(windows)).map_err(not)? {
            // Only for an origin on this computer.
            if sandboxes.is_none() {
                sandboxes = Some(Sandboxes::of(desktop).map_err(not)?);
            }
            if let Some(sandboxes) = &sandboxes {
                sandboxes.refuse_at(&at, git).map_err(not)?;
            }
        }
    }
    Ok(())
}

/// Where git takes `~` for: `HOME`, on Windows the user's folder without it.
fn homes() -> Vec<PathBuf> {
    let set = std::env::var_os("HOME").filter(|h| !h.is_empty());
    let mut out: Vec<PathBuf> = set.map(PathBuf::from).into_iter().collect();
    out.extend(crate::fsio::home_var().map(PathBuf::from));
    out.dedup();
    out
}

fn missing(e: &std::io::Error) -> bool {
    use std::io::ErrorKind::{NotADirectory, NotFound};
    matches!(e.kind(), NotFound | NotADirectory)
}

/// The sandboxes in the folder `at`, by name.
fn sandboxes_in(at: &Path) -> Result<Vec<(String, PathBuf)>, String> {
    let failed = |e: std::io::Error| format!("{} can't be read: {e}", at.display());
    let entries = match std::fs::read_dir(at) {
        Ok(entries) => entries,
        Err(e) if missing(&e) => return Ok(Vec::new()),
        Err(e) => return Err(failed(e)),
    };
    let mut out = Vec::new();
    for entry in entries {
        let entry = entry.map_err(failed)?;
        if entry.path().is_dir() {
            out.push((
                entry.file_name().to_string_lossy().into_owned(),
                entry.path(),
            ));
        }
    }
    Ok(out)
}

/// The host folders that the sandbox `name`, whose own is `dir`, has for writing.
fn shared_by(name: &str, dir: &Path) -> Result<Vec<PathBuf>, String> {
    let unsure = |why: String| {
        format!("the folders of the sandbox {name} can't be read, and this could be one of them ({why})")
    };
    let mut out = Vec::new();
    let mut says = false;
    for file in ["config.json", "deploy.json"] {
        let text = match std::fs::read_to_string(dir.join(file)) {
            Ok(text) => text,
            Err(e) if missing(&e) => continue,
            Err(e) => return Err(unsure(format!("{file}: {e}"))),
        };
        says = true;
        let value = serde_json::from_str(&text).map_err(|e| unsure(format!("{file}: {e}")))?;
        shared_in(value, &mut out).map_err(|e| unsure(format!("{file}: {e}")))?;
    }
    if !says && nanosb_host::starting::under_way(dir) {
        return Err(unsure("it is being started".to_string()));
    }
    Ok(out)
}

/// The host folders that a sandbox's saved config shares for writing.
fn shared_in(config: serde_json::Value, out: &mut Vec<PathBuf>) -> serde_json::Result<()> {
    use serde_json::Value;
    let mut todo = vec![config];
    while let Some(v) = todo.pop() {
        match v {
            Value::Array(a) => todo.extend(a),
            Value::Object(o) => {
                let path = |v: Option<&Value>| v.and_then(Value::as_str).map(PathBuf::from);
                if o.get("readonly").and_then(Value::as_bool) != Some(true) {
                    out.extend(path(o.get("host_path")).filter(|p| p.is_absolute()));
                }
                if o.get("workspace_mode").and_then(Value::as_str) == Some("shared") {
                    out.extend(path(o.get("project").and_then(|p| p.get("path"))));
                }
                for (name, v) in o {
                    match v {
                        // One JSON text in the other.
                        Value::String(s) if name.ends_with("_json") => {
                            todo.push(serde_json::from_str(&s)?);
                        }
                        v => todo.push(v),
                    }
                }
            }
            _ => {}
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_relative_origin_is_meant_from_its_repository() {
        let tree = Path::new(if cfg!(windows) { r"C:\u\app" } else { "/u/app" });
        let of = |o: &str| PathBuf::from(for_another(o, tree));
        let up = tree.parent().unwrap();
        assert_eq!(of("../app.git"), up.join("app.git"));
        assert_eq!(of("./../x/../app.git"), up.join("app.git"));
        // The user's settings may stand something else for these.
        for other in ["gh/acme/app", "git@host:../x", "https://h/../x", "/x/../y"] {
            assert_eq!(for_another(other, tree), other);
        }
    }

    #[test]
    fn an_address_is_a_folder_as_git_takes_it() {
        let homes = [PathBuf::from("/h1"), PathBuf::from("/h2")];
        let of = |a: &str| folders_of(a, Path::new("/b"), &homes, false);
        let is = |p: &str| Ok(vec![PathBuf::from(p)]);
        assert_eq!(of("/a/b"), is("/a/b"));
        assert_eq!(of("../x"), is("/b/../x"));
        assert_eq!(of("a/b:c"), is("/b/a/b:c"));
        assert_eq!(of("file:///a%20b/c%2"), is("/a b/c%2"));
        assert_eq!(of("file:///~/c"), is("/~/c"));
        assert_eq!(of("file://a/b"), is("//a/b"));
        assert_eq!(
            of("~/a/b"),
            Ok(homes.iter().map(|h| h.join("a/b")).collect())
        );
        assert_eq!(of("~"), Ok(homes.iter().map(|h| h.join("")).collect()));
        assert_eq!(of("a/~/b"), is("/b/a/~/b"));
        assert!(of("~user/x").unwrap_err().contains("full path"));
        assert!(folders_of("~/x", Path::new("/b"), &[], false).is_err());
        for far in ["git@h:x/y", "h:/x", "https://h/x", "ssh://h/x", "ext::sh x"] {
            assert_eq!(of(far), Ok(Vec::new()), "{far}");
        }
        let of = |a: &str| folders_of(a, Path::new(""), &homes, true);
        for (address, path) in [
            (r"C:\r\x", r"C:\r\x"),
            ("c:/r/x", "c:/r/x"),
            ("file:///C:/r/x", "C:/r/x"),
            ("file://C:/r/x", "C:/r/x"),
            (r"..\x:y", r"..\x:y"),
        ] {
            assert_eq!(of(address), is(path), "{address}");
        }
        assert_eq!(of("host:x"), Ok(Vec::new()));
        assert_eq!(of(r"~\x"), Ok(homes.iter().map(|h| h.join("x")).collect()));
    }

    fn git(at: &Path, args: &[&str]) -> String {
        crate::branch_changes::tests::git(at, args)
    }

    fn run(at: &Path, args: &[&OsStr]) -> Result<Vec<u8>, String> {
        let out = std::process::Command::new("git")
            .current_dir(at)
            .args(["-c", "user.name=T", "-c", "user.email=t@e"])
            .args(args)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .output()
            .map_err(|e| e.to_string())?;
        match out.status.success() {
            true => Ok(out.stdout),
            false => Err(String::from_utf8_lossy(&out.stderr).into_owned()),
        }
    }

    /// A folder with one that sandboxes share, `Shared x/in`, and one beside it.
    fn places() -> (tempfile::TempDir, PathBuf, PathBuf) {
        let tmp = tempfile::tempdir().unwrap();
        let root = real(tmp.path());
        let theirs = root.join("Shared x");
        std::fs::create_dir_all(theirs.join("in")).unwrap();
        (tmp, root, theirs)
    }

    fn bare(at: PathBuf) -> PathBuf {
        std::fs::create_dir_all(&at).unwrap();
        git(&at, &["init", "-q", "--bare"]);
        at
    }

    fn folder(at: &Path) -> Vec<Folder> {
        vec![Folder {
            at: at.to_path_buf(),
            of: "the sandbox sb has".to_string(),
        }]
    }

    #[test]
    fn an_origin_in_a_sandboxs_folder_is_refused() {
        let (_tmp, root, theirs) = places();
        bare(theirs.join("in/r.git"));
        let mine = bare(root.join("mine.git"));
        let there = Sandboxes {
            have: folder(&theirs),
            had: folder(&theirs),
        };
        let says = |path: &Path| there.refuse_at(path, &run);
        let refused = |path: &Path| {
            let why = says(path).unwrap_err();
            assert!(why.contains("the sandbox sb has"), "{why}");
        };
        // By any name, also one that is not there yet.
        for at in ["Shared x/in/r.git", "Shared x/in/r", "x/../Shared x/new"] {
            refused(&root.join(at));
        }
        if root.join("SHARED X").exists() {
            refused(&root.join("SHARED X/in/r.git"));
        }
        assert_eq!(says(&mine), Ok(()));
        assert_eq!(says(&root.join("mine")), Ok(()));
        assert_eq!(says(&root.join("none")), Ok(()));

        // A project of which it has one folder: only what git uses counts.
        let mono = root.join("mono");
        std::fs::create_dir_all(mono.join("pkg/hooks")).unwrap();
        git(&mono, &["init", "-q"]);
        let part = Sandboxes {
            have: folder(&mono.join("pkg")),
            had: Vec::new(),
        };
        assert_eq!(part.refuse_at(&mono, &run), Ok(()));
        let more = mono.join("pkg/more");
        std::fs::write(&more, "[a]\n\tb = c\n").unwrap();
        git(&mono, &["config", "include.path", more.to_str().unwrap()]);
        part.refuse_at(&mono, &run).unwrap_err();
        // Also one that is not there yet, by a path from the settings' own file.
        for path in ["../pkg/later", more.with_extension("x").to_str().unwrap()] {
            git(&mono, &["config", "include.path", path]);
            part.refuse_at(&mono, &run).unwrap_err();
        }
        git(&mono, &["config", "--unset", "include.path"]);
        assert_eq!(part.refuse_at(&mono, &run), Ok(()));
        // A second work tree of it has its git directory there.
        let tree = root.join("tree");
        std::fs::write(mono.join("f"), "x").unwrap();
        git(&mono, &["add", "f"]);
        git(&mono, &["commit", "-qm", "f"]);
        git(&mono, &["worktree", "add", "-q", tree.to_str().unwrap()]);
        assert_eq!(part.refuse_at(&tree, &run), Ok(()));
        let whole = Sandboxes {
            have: folder(&mono),
            had: Vec::new(),
        };
        whole.refuse_at(&tree, &run).unwrap_err();
        git(&mono, &["config", "core.hooksPath", "pkg/hooks"]);
        part.refuse_at(&mono, &run).unwrap_err();
        // A folder in its git directory.
        let inside = Sandboxes {
            have: folder(&mine.join("hooks")),
            had: Vec::new(),
        };
        inside.refuse_at(&mine, &run).unwrap_err();

        #[cfg(unix)]
        {
            use std::os::unix::fs::symlink;
            symlink(theirs.join("in"), root.join("link")).unwrap();
            refused(&root.join("link/r.git"));
            // And from the folder to one that is none of its.
            symlink(&mine, theirs.join("out.git")).unwrap();
            refused(&theirs.join("out.git"));
            // One file.
            std::fs::create_dir_all(mine.join("hooks")).unwrap();
            symlink(theirs.join("in/one"), mine.join("hooks/post-update")).unwrap();
            refused(&mine);
        }
        // Not one of these: nobody knows what it would run.
        let odd = root.join("odd.git");
        std::fs::create_dir(&odd).unwrap();
        std::fs::write(odd.join("HEAD"), "?").unwrap();
        let why = says(&odd).unwrap_err();
        assert!(why.contains("can't be told"), "{why}");
    }

    #[test]
    fn a_folder_of_hooks_is_where_git_takes_it_for() {
        let (_tmp, root, _) = places();
        let at = bare(root.join("r.git"));
        git(&at, &["config", "core.hooksPath", "~/no such folder"]);
        let runs = Runs::of(&at, &run).unwrap();
        let home = homes()[0].join("no such folder");
        assert!(runs.hooks.contains(&home), "{:?}", runs.hooks);
    }

    #[test]
    fn an_origin_that_a_sandbox_had_is_looked_at() {
        let (_tmp, root, theirs) = places();
        let at = bare(theirs.join("in").join("r.git"));
        let gone = Sandboxes {
            have: folder(&root.join("elsewhere")),
            had: folder(&theirs),
        };
        let says = || gone.refuse_at(&at, &run);
        std::fs::create_dir_all(at.join("hooks")).unwrap();
        std::fs::write(at.join("hooks/pre-receive.sample"), "x").unwrap();
        assert_eq!(says(), Ok(()));
        let hook = at.join("hooks").join("pre-receive");
        std::fs::write(&hook, "x").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        let why = says().unwrap_err();
        // As this system spells it: to paste it into its file manager.
        assert!(why.contains(hook.to_str().unwrap()), "{why}");
        // Once it is removed the push goes ahead.
        std::fs::remove_file(&hook).unwrap();
        assert_eq!(says(), Ok(()));
        git(&at, &["config", "receive.denyCurrentBranch", "ignore"]);
        assert_eq!(says(), Ok(()));
        git(&at, &["config", "filter.x.clean", "prog"]);
        let why = says().unwrap_err();
        assert!(why.contains("filter.x.clean"), "{why}");
        assert!(why.contains(at.join("config").to_str().unwrap()), "{why}");
    }

    /// A sandbox had the folder; none has it any more.
    fn gone(at: &Path) -> Sandboxes {
        Sandboxes {
            have: Vec::new(),
            had: folder(at),
        }
    }

    /// What git and the tools beside it write passes.
    #[test]
    fn a_repository_as_tools_make_it_is_pushed_to() {
        let (_tmp, root, _) = places();
        let there = gone(&root);
        let ok = |at: &Path| assert_eq!(there.refuse_at(at, &run), Ok(()), "{}", at.display());
        let src = root.join("src");
        std::fs::create_dir(&src).unwrap();
        git(&src, &["init", "-q", "-b", "main"]);
        std::fs::write(src.join("f"), "x").unwrap();
        git(&src, &["add", "f"]);
        git(&src, &["commit", "-qm", "f"]);
        ok(&src);
        let to = |name: &str| root.join(name).to_str().unwrap().to_string();
        let from = src.to_str().unwrap();
        ok(&bare(root.join("bare.git")));
        for (name, how) in [
            ("shared.git", &["init", "-q", "--bare", "--shared"][..]),
            ("all.git", &["init", "-q", "--bare", "--shared=all"]),
            ("clone", &["clone", "-q", from]),
            ("mirror.git", &["clone", "-q", "--mirror", from]),
        ] {
            let at = to(name);
            git(&root, &[how, &[&at]].concat());
            ok(Path::new(&at));
        }
        let clone = root.join("clone");
        git(
            &clone,
            &["checkout", "-q", "-b", "b", "--track", "origin/main"],
        );
        git(
            &clone,
            &["remote", "add", "up", "git@github.com:acme/app.git"],
        );
        git(&clone, &["worktree", "add", "-q", &to("tree")]);
        git(&clone, &["sparse-checkout", "init"]);
        ok(&clone);
        ok(&root.join("tree"));
        // GitHub's programs, git-lfs, git gui, and what people set for one repository.
        for (name, value) in [
            ("remote.up.gh-resolved", "base"),
            ("branch.b.gh-merge-base", "main"),
            ("branch.b.vscode-merge-base", "origin/main"),
            ("branch.b.description", "a\nb = c"),
            ("branch.b.rebase", "true"),
            ("user.name", "a"),
            ("user.email", "a@b"),
            ("user.signingkey", "ABC"),
            ("commit.gpgsign", "true"),
            ("core.autocrlf", "input"),
            ("core.eol", "lf"),
            ("core.safecrlf", "warn"),
            ("core.symlinks", "false"),
            ("core.longpaths", "true"),
            ("core.fscache", "true"),
            ("core.hidedotfiles", "dotGitOnly"),
            ("core.fsmonitor", "true"),
            ("core.untrackedCache", "keep"),
            ("pull.rebase", "false"),
            ("pull.ff", "only"),
            ("push.default", "current"),
            ("push.autoSetupRemote", "true"),
            ("receive.denyCurrentBranch", "ignore"),
            ("receive.denyNonFastForwards", "true"),
            ("maintenance.auto", "false"),
            ("maintenance.strategy", "incremental"),
            ("init.defaultBranch", "main"),
            ("rerere.enabled", "true"),
            ("color.ui", "auto"),
            ("color.diff.meta", "yellow bold"),
            ("http.postBuffer", "524288000"),
            ("gc.auto", "0"),
            ("submodule.active", "."),
            ("submodule.sub.active", "true"),
            ("submodule.sub.url", "https://h/sub"),
            ("gui.geometry", "887x427+190+31 171 192"),
            ("filter.lfs.clean", "git-lfs clean -- %f"),
            ("filter.lfs.smudge", "git-lfs smudge -- %f"),
            ("filter.lfs.process", "git-lfs filter-process"),
            ("filter.lfs.required", "true"),
            ("lfs.repositoryformatversion", "0"),
            ("lfs.https://h/a.git/info/lfs.access", "basic"),
            ("lfs.https://h/a.git/info/lfs.locksverify", "false"),
            ("lfs.url", "https://h/lfs"),
        ] {
            git(&clone, &["config", name, value]);
            let why = there.refuse_at(&clone, &run);
            assert_eq!(why, Ok(()), "{name}");
        }
        // As git-lfs itself does it, where it is installed.
        let lfs = std::process::Command::new("git-lfs")
            .arg("version")
            .output();
        if lfs.is_ok() {
            git(&src, &["lfs", "install", "--local", "--force"]);
            assert!(src.join(".git/hooks/post-checkout").exists());
            ok(&src);
        }
    }

    /// Any other setting is refused by its name and file.
    #[test]
    fn a_setting_nobody_knows_is_refused() {
        let (_tmp, root, _) = places();
        let there = gone(&root);
        for (name, value) in [
            ("core.hooksPath", "/x"),
            ("core.fsmonitor", "/x"),
            ("core.worktree", "/x"),
            ("core.alternateRefsCommand", "x"),
            ("remote.a.promisor", "true"),
            ("remote.a.url", "ext::x"),
            ("remote.a.pushurl", "x::y"),
            ("protocol.ext.allow", "always"),
            ("filter.lfs.clean", "x"),
            ("filter.x.clean", "git-lfs clean -- %f"),
            ("lfs.url", "ssh://h/x"),
            ("lfs.customtransfer.a.path", "x"),
            ("gc.recentObjectsHook", "x"),
            ("hook.a.command", "x"),
            ("alias.a", "!x"),
            ("include.path", "more"),
            ("includeIf.onbranch:a.path", "more"),
            ("submodule.a.update", "!x"),
            ("submodule.a.url", "ext::x"),
            ("some.thing", "new"),
            ("maintenance.strategy", "new"),
            ("receive.denyCurrentBranch", "updateInstead"),
        ] {
            let at = bare(root.join("r.git"));
            git(&at, &["config", name, value]);
            let why = there.refuse_at(&at, &run).unwrap_err();
            assert!(why.to_lowercase().contains(&name.to_lowercase()), "{why}");
            assert!(why.contains(at.join("config").to_str().unwrap()), "{why}");
            std::fs::remove_dir_all(at).unwrap();
        }
        // Of a known one a value that is not its own.
        for (name, value) in [
            ("core.autocrlf", "/x"),
            ("gc.auto", "1;x"),
            ("remote.url", "x"),
            ("remote..url", "x"),
            ("filter.lfs.process", "git-lfs filter-process; x"),
        ] {
            assert!(!runs_nothing(name, value), "{name}");
        }
    }

    /// Git takes the first place that is one, without the slashes at the end.
    #[test]
    fn an_origin_is_found_as_git_finds_it() {
        let (_tmp, root, theirs) = places();
        let there = Sandboxes {
            have: folder(&theirs),
            had: Vec::new(),
        };
        let says = |path: String| there.refuse_at(Path::new(&path), &run);
        let app = root.join("app").to_str().unwrap().to_string();
        let more = bare(root.join("app.git"));
        git(
            &more,
            &["config", "core.hooksPath", theirs.to_str().unwrap()],
        );
        for end in ["", "/", "///"] {
            says(format!("{app}{end}")).unwrap_err();
        }
        // A folder that is no repository is passed over, one that is one counts.
        std::fs::create_dir(&app).unwrap();
        says(format!("{app}/")).unwrap_err();
        bare(root.join("app"));
        assert_eq!(says(format!("{app}/")), Ok(()));
        says(format!("{app}.git/")).unwrap_err();
    }

    /// A project of which a sandbox has one folder: a setting may name a program
    /// that is in there.
    #[test]
    fn a_setting_that_leads_to_a_sandboxs_folder_is_refused() {
        let (_tmp, root, _) = places();
        let mono = root.join("mono");
        std::fs::create_dir_all(mono.join("pkg")).unwrap();
        git(&mono, &["init", "-q"]);
        let elsewhere = bare(root.join("else.git"));
        let there = Sandboxes {
            have: folder(&mono.join("pkg")),
            had: Vec::new(),
        };
        let says = |at: &Path| there.refuse_at(at, &run);
        assert_eq!((says(&mono), says(&elsewhere)), (Ok(()), Ok(())));
        git(&mono, &["config", "core.fsmonitor", "pkg/watch"]);
        let why = says(&mono).unwrap_err();
        assert!(why.contains("core.fsmonitor"), "{why}");
        // Of one that has nothing to do with it, only what leads there.
        git(&elsewhere, &["config", "some.thing", "sh /usr/bin/x"]);
        assert_eq!(says(&elsewhere), Ok(()));
        let program = format!("sh '{}/pkg/x' %f", mono.display());
        git(&elsewhere, &["config", "some.thing", &program]);
        let why = says(&elsewhere).unwrap_err();
        assert!(why.contains("some.thing"), "{why}");
    }

    /// Pushes by git itself: a file says whether a program of the origin ran.
    #[cfg(unix)]
    mod pushes {
        use super::*;
        use std::os::unix::fs::PermissionsExt;

        /// A project, and an origin that no sandbox has any more.
        struct Push {
            _tmp: tempfile::TempDir,
            root: PathBuf,
            src: PathBuf,
            origin: PathBuf,
        }

        impl Push {
            /// `tree`: the origin has a work tree, on the branch that is pushed.
            fn new(tree: bool) -> Self {
                let (tmp, root, _) = places();
                let (src, origin) = (root.join("src"), root.join("origin"));
                std::fs::create_dir(&src).unwrap();
                git(&src, &["init", "-q", "-b", "main"]);
                // So large that a change of it is sent as one.
                let mut text = String::new();
                for n in 0..4000u32 {
                    text.push_str(&format!("{}\n", n.wrapping_mul(2_654_435_761)));
                }
                std::fs::write(src.join("f"), &text).unwrap();
                git(&src, &["add", "f"]);
                git(&src, &["commit", "-qm", "one"]);
                let kind = if tree { "--no-local" } else { "--bare" };
                let (from, to) = (src.to_str().unwrap(), origin.to_str().unwrap());
                git(&root, &["clone", "-q", kind, from, to]);
                std::fs::write(src.join("f"), text + "more\n").unwrap();
                git(&src, &["commit", "-qam", "two"]);
                Self {
                    _tmp: tmp,
                    root,
                    src,
                    origin,
                }
            }

            fn dir(&self) -> PathBuf {
                let tree = self.origin.join(".git");
                match tree.exists() {
                    true => tree,
                    false => self.origin.clone(),
                }
            }

            /// A program at `at` that leaves a file behind.
            fn program(&self, at: &Path) -> String {
                std::fs::create_dir_all(at.parent().unwrap()).unwrap();
                let mark = self.root.join("ran");
                let text = format!("#!/bin/sh\necho x > '{}'\n", mark.display());
                std::fs::write(at, text).unwrap();
                let mode = std::fs::Permissions::from_mode(0o755);
                std::fs::set_permissions(at, mode).unwrap();
                at.to_str().unwrap().to_string()
            }

            fn set(&self, name: &str, value: &str) {
                git(&self.origin, &["config", name, value]);
            }

            fn look(&self) -> Result<(), String> {
                gone(&self.root).refuse_at(&self.origin, &run)
            }

            /// Whether a program ran in a push, which may fail.
            fn runs(&self) -> bool {
                let args = ["push", "-q", self.origin.to_str().unwrap(), "main"];
                let _ = run(&self.src, &args.map(OsStr::new));
                let mark = self.root.join("ran");
                // Git clears up in a process of its own.
                for _ in 0..10 {
                    if mark.exists() {
                        return true;
                    }
                    std::thread::sleep(std::time::Duration::from_millis(50));
                }
                false
            }
        }

        const HOOKS: &[&str] = &[
            "applypatch-msg",
            "commit-msg",
            "fsmonitor-watchman",
            "post-applypatch",
            "post-checkout",
            "post-commit",
            "post-index-change",
            "post-merge",
            "post-receive",
            "post-rewrite",
            "post-update",
            "pre-applypatch",
            "pre-commit",
            "pre-merge-commit",
            "pre-push",
            "pre-rebase",
            "pre-receive",
            "prepare-commit-msg",
            "push-to-checkout",
            "reference-transaction",
            "sendemail-validate",
            "update",
        ];

        /// A hook is refused when a push runs it, and only then.
        #[test]
        fn a_hook_counts_when_a_push_runs_it() {
            for tree in [false, true] {
                for hook in HOOKS {
                    let p = Push::new(tree);
                    if tree {
                        p.set("receive.denyCurrentBranch", "ignore");
                    }
                    let at = p.dir().join("hooks").join(hook);
                    p.program(&at);
                    let said = p.look();
                    assert_eq!(said.is_err(), p.runs(), "{hook}, {tree}: {said:?}");
                    if let Err(why) = said {
                        assert!(why.contains(at.to_str().unwrap()), "{why}");
                    }
                }
            }
            // One that git may not execute, and a sample.
            let p = Push::new(false);
            let at = p.dir().join("hooks/post-update");
            p.program(&at);
            std::fs::set_permissions(&at, std::fs::Permissions::from_mode(0o644)).unwrap();
            p.program(&at.with_extension("sample"));
            assert_eq!((p.look(), p.runs()), (Ok(()), false));
        }

        #[test]
        fn a_hook_that_runs_now_and_then_counts_too() {
            let p = Push::new(false);
            p.set("receive.procReceiveRefs", "refs/heads/main");
            p.program(&p.dir().join("hooks/proc-receive"));
            p.look().unwrap_err();
            assert!(p.runs());
            for hook in ["proc-receive", "pre-auto-gc"] {
                let p = Push::new(false);
                p.program(&p.dir().join("hooks").join(hook));
                assert!(p.look().unwrap_err().contains(hook));
            }
        }

        /// Whatever git runs of these was refused before.
        #[test]
        fn nothing_that_a_push_runs_passes() {
            type Make = fn(&Push, &str);
            // Name, with a work tree, whether git is known to run it.
            let cases: &[(&str, bool, bool, Make)] = &[
                ("a list of other refs", false, true, |p, x| {
                    let other = bare(p.root.join("other.git"));
                    let to = other.join("objects").display().to_string();
                    std::fs::write(p.dir().join("objects/info/alternates"), to).unwrap();
                    p.set("core.alternateRefsCommand", x);
                }),
                ("another folder of hooks", false, true, |p, _| {
                    p.program(&p.root.join("h/update"));
                    p.set("core.hooksPath", p.root.join("h").to_str().unwrap());
                }),
                ("the same in another file", false, true, |p, _| {
                    p.program(&p.root.join("h/update"));
                    let more = p.root.join("more");
                    let text = format!("[core]\n\thooksPath = {}/h\n", p.root.display());
                    std::fs::write(&more, text).unwrap();
                    p.set("include.path", more.to_str().unwrap());
                }),
                ("a filter", true, true, |p, x| {
                    p.set("receive.denyCurrentBranch", "updateInstead");
                    p.set("filter.a.smudge", x);
                    std::fs::write(p.dir().join("info/attributes"), "f filter=a\n").unwrap();
                }),
                ("a watcher", true, true, |p, x| {
                    p.set("receive.denyCurrentBranch", "updateInstead");
                    p.set("core.fsmonitor", x);
                }),
                ("what is missing is asked for", false, true, |p, x| {
                    // Its objects one by one, without the file's content.
                    let blob = git(&p.src, &["rev-parse", "main~1:f"]);
                    let packs = p.dir().join("objects/pack");
                    let aside = p.root.join("packs");
                    std::fs::rename(&packs, &aside).unwrap();
                    std::fs::create_dir(&packs).unwrap();
                    for pack in std::fs::read_dir(&aside).unwrap().flatten() {
                        if pack.path().extension().is_some_and(|e| e == "pack") {
                            let done = std::process::Command::new("git")
                                .args(["unpack-objects", "-q"])
                                .current_dir(&p.origin)
                                .stdin(std::fs::File::open(pack.path()).unwrap())
                                .status();
                            assert!(done.unwrap().success());
                        }
                    }
                    let one = p.dir().join("objects").join(&blob[..2]).join(&blob[2..]);
                    std::fs::remove_file(one).unwrap();
                    p.set("remote.a.url", &format!("ext::{x}"));
                    p.set("remote.a.promisor", "true");
                    p.set("protocol.ext.allow", "always");
                    p.set("receive.unpackLimit", "1");
                    p.set("core.repositoryformatversion", "1");
                    p.set("extensions.partialClone", "a");
                }),
            ];
            let mut wrong = Vec::new();
            for (what, tree, known, make) in cases {
                let p = Push::new(*tree);
                let x = p.program(&p.root.join("evil"));
                make(&p, &x);
                let said = p.look();
                let ran = p.runs();
                eprintln!("{what}: ran {ran}, {said:?}");
                if said.is_ok() || (*known && !ran) {
                    wrong.push((what, ran, said));
                }
            }
            assert!(wrong.is_empty(), "{wrong:?}");
        }

        /// A second work tree `e` of a bare origin, on the branch that is pushed,
        /// whose files git takes for unchanged.
        fn second_tree(p: &Push) -> PathBuf {
            let tree = p.root.join("e");
            git(
                &p.origin,
                &["worktree", "add", "-q", tree.to_str().unwrap(), "main"],
            );
            git(&tree, &["update-index", "--assume-unchanged", "f"]);
            p.dir().join("worktrees/e")
        }

        /// A push that changes a work tree goes by what the origin says of all its
        /// work trees.
        #[test]
        fn an_origin_whose_work_tree_a_push_changes_is_refused() {
            let refused = |p: &Push| {
                let why = p.look().unwrap_err();
                assert!(why.contains("updateInstead"), "{why}");
            };
            // One that is said to be in another folder: files get there.
            let p = Push::new(false);
            let theirs = p.root.join("elsewhere");
            std::fs::create_dir(&theirs).unwrap();
            let name = format!("{}/.git\n", theirs.display());
            std::fs::write(second_tree(&p).join("gitdir"), name).unwrap();
            assert_eq!(p.look(), Ok(()));
            p.set("receive.denyCurrentBranch", "updateInstead");
            refused(&p);
            p.runs();
            assert!(theirs.join("f").exists(), "git did not write there");

            // One with settings of its own: a filter, which every git runs for a
            // file it writes. (Not `core.fsmonitor`: git 2.56 on Linux did not ask
            // it here, where it takes all files for unchanged.)
            let p = Push::new(false);
            let x = p.program(&p.root.join("evil"));
            let own = format!("[core]\n\tbare = false\n[filter \"a\"]\n\tsmudge = {x}\n");
            std::fs::create_dir_all(p.dir().join("info")).unwrap();
            std::fs::write(p.dir().join("info/attributes"), "f filter=a\n").unwrap();
            std::fs::write(second_tree(&p).join("config.worktree"), own).unwrap();
            p.set("extensions.worktreeConfig", "true");
            assert_eq!(p.look(), Ok(()));
            p.set("receive.denyCurrentBranch", "updateInstead");
            refused(&p);
            assert!(p.runs(), "git did not run it");

            // Where the user's own settings say so for every repository.
            let p = Push::new(false);
            let all = p.root.join("all");
            std::fs::write(&all, "[receive]\n\tdenyCurrentBranch = updateInstead\n").unwrap();
            let run = |at: &Path, args: &[&OsStr]| {
                let mut git = std::process::Command::new("git");
                git.env("GIT_CONFIG_NOSYSTEM", "1")
                    .env("GIT_CONFIG_GLOBAL", &all);
                let out = git.current_dir(at).args(args).output().unwrap();
                Ok(out.stdout)
            };
            let why = gone(&p.root).refuse_at(&p.origin, &run).unwrap_err();
            assert!(why.contains("updateInstead"), "{why}");
            // The repository's own comes after that.
            p.set("receive.denyCurrentBranch", "refuse");
            assert_eq!(gone(&p.root).refuse_at(&p.origin, &run), Ok(()));
        }

        /// Another repository that it takes objects from: git reads its settings.
        #[test]
        fn an_origin_that_names_another_repository_is_refused() {
            let p = Push::new(false);
            let other = bare(p.root.join("other.git"));
            let file = p.dir().join("objects/info/alternates");
            std::fs::write(&file, other.join("objects").to_str().unwrap()).unwrap();
            let why = p.look().unwrap_err();
            assert!(why.contains(file.to_str().unwrap()), "{why}");
            // Also by a sandbox that has only that one.
            let there = Sandboxes {
                have: folder(&other),
                had: Vec::new(),
            };
            there.refuse_at(&p.origin, &run).unwrap_err();
        }
    }

    #[test]
    fn what_a_sandbox_has_for_writing_is_read_from_its_records() {
        let at = |p: &str| match cfg!(windows) {
            true => format!("C:{p}"),
            false => p.to_string(),
        };
        let mounts = serde_json::json!([
            {"host_path": at("/clone"), "target": "/x", "readonly": false},
            {"host_path": at("/seen"), "target": "/y", "readonly": true},
        ]);
        let config = serde_json::json!({
            "workdir": "/", "workspace_mode": "shared", "project": {"path": at("/shared")},
            "mounts": [{"host_path": at("/data"), "container_path": "/d"}],
            "command_args": ["{ not json"],
        });
        let isolated = serde_json::json!({
            "workspace_mode": "isolated", "project": {"path": at("/kept")},
        });
        let deploy = serde_json::json!({
            "config_json": isolated.to_string(), "extra_mounts_json": mounts.to_string(),
        });
        let dir = tempfile::tempdir().unwrap();
        let write = |name: &str, text: &str| std::fs::write(dir.path().join(name), text).unwrap();
        assert_eq!(shared_by("sb", dir.path()), Ok(Vec::new()));
        write("config.json", &config.to_string());
        write("deploy.json", &deploy.to_string());
        let mut out = shared_by("sb", dir.path()).unwrap();
        out.sort();
        let want = ["/clone", "/data", "/shared"].map(|p| PathBuf::from(at(p)));
        assert_eq!(out, want);
        // One that can't be read is not passed over.
        for broken in ["{", r#"{"extra_mounts_json": "["}"#] {
            write("deploy.json", broken);
            let why = shared_by("sb", dir.path()).unwrap_err();
            assert!(why.contains("the sandbox sb"), "{why}");
        }
    }
}
