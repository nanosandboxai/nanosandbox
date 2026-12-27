//! An `origin` that is a folder on this computer.
//!
//! Git takes a path or a `file://` address for one, and a push to it runs what
//! that repository's hooks and settings say. So none goes to one that a sandbox
//! can write to, nor to one in a folder that a sandbox had when there is something
//! that git would run ([`Sandboxes::refuse`]).

use std::ffi::{OsStr, OsString};
use std::path::{Component, Path, PathBuf};

use nanosb_platform::fs::path_file_id;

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
            None => return nanosb_platform::path::simplify(&there.join(rest)),
        }
    }
    nanosb_platform::path::simplify(&path)
}

/// Whether `inner` is `outer` or in it, whatever they are called.
fn within(inner: &Path, outer: &Path) -> bool {
    let id = path_file_id(outer).ok();
    inner.starts_with(outer)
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

/// What a push to a repository on this computer runs, or reads its settings from.
struct Runs {
    /// Its git directories.
    dirs: Vec<PathBuf>,
    /// Its folders of hooks.
    hooks: Vec<PathBuf>,
    settings: Vec<Setting>,
    /// Files that its settings name as more of them, there or not.
    included: Vec<PathBuf>,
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
        let line = |args| Ok::<_, String>(PathBuf::from(ask(args)?.trim_end_matches(['\r', '\n'])));
        let own = line(&["rev-parse", "--absolute-git-dir"])?;
        // (Relative to where it is asked.)
        let common = base.join(line(&["rev-parse", "--git-common-dir"])?);
        let all = ask(&["config", "--list", "--show-scope", "--show-origin", "-z"])?;
        let mut settings = Vec::new();
        let mut parts = all.split('\0');
        // The user's own settings run on every push of theirs.
        while let (Some(scope), Some(file), Some(set)) = (parts.next(), parts.next(), parts.next())
        {
            if matches!(scope, "local" | "worktree") {
                let (name, value) = set.split_once('\n').unwrap_or((set, ""));
                settings.push(Setting {
                    file: own.join(file.strip_prefix("file:").unwrap_or(file)),
                    name: name.to_lowercase(),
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
            dirs: vec![own, common],
            hooks,
            settings,
            included,
        })
    }

    /// The hooks in its folders, but git's samples.
    fn hook_files(&self) -> Result<Vec<PathBuf>, String> {
        let mut out = Vec::new();
        for dir in &self.hooks {
            let failed = |e: std::io::Error| format!("{} can't be read: {e}", dir.display());
            let entries = match std::fs::read_dir(dir) {
                Ok(entries) => entries,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
                Err(e) => return Err(failed(e)),
            };
            for entry in entries {
                let path = entry.map_err(failed)?.path();
                if path.extension().is_none_or(|e| e != "sample") {
                    out.push(path);
                }
            }
        }
        Ok(out)
    }

    /// The first file of its own that has git run something on a push.
    fn program(&self) -> Result<Option<String>, String> {
        let set = self.settings.iter().find(|s| runs(&s.name, &s.value));
        if let Some(set) = set {
            return Ok(Some(format!("{} ({})", set.file.display(), set.name)));
        }
        let hook = self.hook_files()?.into_iter().next();
        Ok(hook.map(|h| h.display().to_string()))
    }

    /// Which of `folders` something of it is in.
    fn folder<'a>(&self, folders: &'a [Folder]) -> Result<Option<&'a Folder>, String> {
        let hooks = self.hook_files()?;
        let files = self.settings.iter().map(|s| &s.file);
        let files = files.chain(&self.included).chain(&hooks);
        let files: Vec<PathBuf> = files.map(|f| real(f)).collect();
        let dirs = self.dirs.iter().chain(&self.hooks);
        let dirs: Vec<PathBuf> = dirs.map(|d| real(d)).collect();
        Ok(folders.iter().find(|f| {
            files.iter().any(|p| within(p, &f.at))
                || dirs.iter().any(|p| within(p, &f.at) || within(&f.at, p))
        }))
    }
}

/// Whether git runs `value` as a program where the setting `name` (lower case) has
/// it.
fn runs(name: &str, value: &str) -> bool {
    const LAST: &[&str] = &[
        "askpass",
        "clean",
        "cmd",
        "driver",
        "editor",
        "external",
        "gitproxy",
        "helper",
        "hookspath",
        "pager",
        "process",
        "program",
        "receivepack",
        "smudge",
        "textconv",
        "uploadpack",
        "vcs",
    ];
    let section = name.split('.').next().unwrap_or_default();
    let last = name.rsplit('.').next().unwrap_or_default();
    let switch = matches!(
        value.to_lowercase().as_str(),
        "" | "true" | "false" | "yes" | "no" | "on" | "off" | "0" | "1"
    );
    match last {
        "fsmonitor" => !switch,
        _ => {
            matches!(section, "alias" | "hook" | "pager")
                || LAST.contains(&last)
                || last.ends_with("command")
                || last.ends_with("hook")
                || value.starts_with('!')
        }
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
        let mut was = None;
        // In the order git looks.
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
            let had = found(&self.had).or(all.folder(&self.had)?.cloned());
            if let (Some(folder), None) = (had, &was) {
                was = all.program()?.map(|what| (folder, what));
            }
        }
        match was {
            Some((folder, what)) => Err(format!(
                "a sandbox worked in {}, and git would run what {what} says. Look at that file, and remove it if it is not yours",
                folder.at.display()
            )),
            None => Ok(()),
        }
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
            .args(args)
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
        let at = bare(theirs.join("in/r.git"));
        let gone = Sandboxes {
            have: folder(&root.join("elsewhere")),
            had: folder(&theirs),
        };
        let says = || gone.refuse_at(&at, &run);
        std::fs::create_dir_all(at.join("hooks")).unwrap();
        std::fs::write(at.join("hooks/pre-receive.sample"), "x").unwrap();
        assert_eq!(says(), Ok(()));
        let hook = at.join("hooks/pre-receive");
        std::fs::write(&hook, "x").unwrap();
        let why = says().unwrap_err();
        assert!(why.contains(hook.to_str().unwrap()), "{why}");
        // Once it is removed the push goes ahead.
        std::fs::remove_file(&hook).unwrap();
        assert_eq!(says(), Ok(()));
        git(&at, &["config", "receive.denyCurrentBranch", "ignore"]);
        assert_eq!(says(), Ok(()));
        git(&at, &["config", "filter.x.clean", "prog"]);
        let why = says().unwrap_err();
        assert!(why.contains("(filter.x.clean)"), "{why}");
        assert!(why.contains("config"), "{why}");
    }

    #[test]
    fn a_setting_that_runs_a_program_is_known() {
        for (name, value) in [
            ("core.hookspath", "/x"),
            ("core.fsmonitor", "/x"),
            ("core.sshcommand", "x"),
            ("core.alternaterefscommand", "x"),
            ("filter.a.b.process", "x"),
            ("gc.recentobjectshook", "x"),
            ("uploadpack.packobjectshook", "x"),
            ("hook.x.command", "x"),
            ("alias.push", "status"),
            ("credential.helper", "x"),
            ("submodule.x.update", "!x"),
        ] {
            assert!(runs(name, value), "{name}");
        }
        for (name, value) in [
            ("core.fsmonitor", "true"),
            ("core.bare", "true"),
            ("remote.origin.url", "x"),
            ("receive.denycurrentbranch", "updateInstead"),
            ("filter.lfs.required", "true"),
        ] {
            assert!(!runs(name, value), "{name}");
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
