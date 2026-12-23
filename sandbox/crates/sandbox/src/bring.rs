//! Bringing a sandbox's commits into the user's repository.
//!
//! What a sandbox says about its history may be wrong, by accident or not: a
//! commit whose parent is missing, a list of commits where its history is cut
//! off, a tree git would never make. So nothing goes straight to where it stays:
//! it is put in a folder of its own first ([`Side`]), is checked there to be
//! whole with the user's objects alone, and only then moves to the user's and
//! the real refs are written.

use std::collections::{HashMap, HashSet};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use git2::{ObjectType, Oid, Repository};

use crate::big_blob;
use crate::clone_git::{slashes, CloneGit};
use crate::clone_worker::{in_time, io_problem, over_a_limit, problem, up_to, Problem};
use crate::lfs::{Pointer, Store, POINTER_MAX};

/// Where fetched commits wait.
const INCOMING: &str = "refs/nanosb-incoming/";

/// An entry of a tree: name, mode as it is written there, object.
type Entry = (Vec<u8>, Vec<u8>, Oid);
const TREE: &[u8] = b"40000";
/// A submodule's commit.
const GITLINK: &[u8] = b"160000";
/// A file's or a link's; `100664` git once wrote.
const BLOBS: [&[u8]; 4] = [b"100644", b"100755", b"100664", b"120000"];

/// LFS pointers, with the names of their files.
type Pointers = Vec<(Pointer, String)>;

/// The largest folder listing taken (git's own are far below).
const TREE_MAX: u64 = 64 << 20;

/// A ref that a save wrote: its name, what it holds now and held before.
#[derive(Debug, Clone)]
pub(crate) struct Written {
    pub name: String,
    pub id: Oid,
    pub was: Option<Oid>,
}

/// Commits that are in the user's repository, whole, until this is dropped:
/// the refs that hold them go then.
#[must_use]
pub(crate) struct Incoming<'r, 'c> {
    repo: &'r Repository,
    clone: &'c CloneGit,
    /// Contents in Git LFS came with it.
    came: bool,
    refs: Vec<String>,
    /// All that came.
    objects: Vec<Oid>,
    contents: Vec<Pointer>,
}

impl Incoming<'_, '_> {
    /// Once the real refs are `written`, and before the clone may go: whether
    /// all that came is still there. A clean-up of the user's (`git gc`) that
    /// began before those refs were there knows nothing of them. If something is
    /// gone those refs are put back to what they were: one that stayed would
    /// tell the next save that the work is there.
    pub fn settled(self, written: &[Written]) -> Result<(), String> {
        let there = self.is_there();
        if there.is_ok() && self.came {
            self.clone
                .lfs_came_into(written.iter().map(|w| w.name.clone()));
        }
        if there.is_err() {
            for w in written {
                let log = "nanosb: could not be saved";
                // Only what this save wrote.
                let _ = match w.was {
                    Some(was) => self.repo.reference_matching(&w.name, was, true, w.id, log),
                    None => self.repo.find_reference(&w.name).and_then(|mut r| {
                        match r.target() == Some(w.id) {
                            true => r.delete().map(|()| r),
                            false => Ok(r),
                        }
                    }),
                };
            }
        }
        there
    }

    fn is_there(&self) -> Result<(), String> {
        let gone = |what: String| {
            problem(
                Problem::Incomplete,
                format!(
                    "{what} is gone from the project again, maybe by a clean-up that ran (git gc)"
                ),
            )
        };
        // Opened anew: this one still reads packs that were deleted.
        let failed = |e: git2::Error| format!("the project could not be read again: {e}");
        let repo = Repository::open(self.repo.path()).map_err(failed)?;
        let odb = repo.odb().map_err(failed)?;
        for id in &self.objects {
            if !odb.exists(*id) {
                return Err(gone(format!("the object {id}")));
            }
        }
        let store = Store::of(&repo);
        match self.contents.iter().find(|p| !store.has(p)) {
            Some(p) => Err(gone(format!("the Git LFS content {}", p.oid))),
            None => Ok(()),
        }
    }
}

impl Drop for Incoming<'_, '_> {
    fn drop(&mut self) {
        for name in &self.refs {
            if let Ok(mut r) = self.repo.find_reference(name) {
                let _ = r.delete();
            }
        }
    }
}

/// Bring what each `(ref in the clone, what it holds)` of `wanted` reaches
/// into `source`, nothing else.
///
/// It is put together and checked in a [`Side`] folder first, which sees the
/// user's objects but not the clone's. Until all checks have passed nothing is
/// in the user's repository, and what is refused never was.
pub(crate) fn bring<'r, 'c>(
    source: &'r Repository,
    clone: &'c CloneGit,
    wanted: &[(String, Oid)],
) -> Result<Incoming<'r, 'c>, String> {
    bring_but(source, clone, wanted, &|_| false, None)
}

/// [`bring`] where nothing is taken for the user's because a ref holds it whose
/// name `not` says yes to, and where the contents in Git LFS of the commits up
/// to `known` are not looked for.
pub(crate) fn bring_but<'r, 'c>(
    source: &'r Repository,
    clone: &'c CloneGit,
    wanted: &[(String, Oid)],
    not: &dyn Fn(&str) -> bool,
    known: Option<Oid>,
) -> Result<Incoming<'r, 'c>, String> {
    few_files();
    sweep(source);
    let place = format!("{}-{}", std::process::id(), uuid::Uuid::new_v4().simple());
    let ids: Vec<Oid> = wanted.iter().map(|(_, id)| *id).collect();
    let side = Side::new(source, &place, not)?;
    let (objects, pointers) = side.fill(clone, &ids, known)?;
    let alone = side.open(None)?;
    whole(&alone, &ids)?;
    git_reads(&alone, &ids)?;
    drop(alone);
    in_time()?;
    let store = Store::of(source);
    let (taken, contents) = take_lfs(&store, clone, &pointers, false)?;
    if let Err(e) = side.hand_over() {
        taken.iter().for_each(|p| store.drop_again(p));
        return Err(e);
    }
    let mut incoming = Incoming {
        repo: source,
        clone,
        came: !taken.is_empty(),
        refs: Vec::new(),
        objects,
        contents,
    };
    for (n, id) in ids.iter().enumerate() {
        let name = format!("{INCOMING}{place}/{n}");
        source
            .reference(&name, *id, false, "nanosb: a sandbox's work")
            .map_err(|e| format!("{name} could not be written: {e}"))?;
        incoming.refs.push(name);
    }
    Ok(incoming)
}

/// Those of `files` that are pointers of Git LFS.
fn pointers_in(odb: &git2::Odb<'_>, files: Vec<NewFile>) -> Result<Pointers, git2::Error> {
    let mut out = Vec::new();
    for file in files {
        if file.size < POINTER_MAX && !file.link {
            let object = odb.read(file.id)?;
            out.extend(Pointer::parse(object.data()).map(|p| (p, file.path)));
        }
    }
    Ok(out)
}

/// The paths of the files in Git LFS that the commits up to `branch` of `repo`
/// have and those up to `base` have not, also those of a commit in between that
/// are gone later: a push has to send the content of all of them.
pub(crate) fn lfs_files(
    repo: &Repository,
    branch: &str,
    base: &str,
) -> Result<Vec<String>, String> {
    let commit = |name: &str| {
        repo.revparse_single(name)
            .and_then(|o| o.peel_to_commit())
            .map(|c| c.id())
            .map_err(|e| format!("{name} could not be read: {e}"))
    };
    let found = whole_but(repo, &[commit(branch)?], &[commit(base)?])?;
    let read = |e: git2::Error| format!("the files of {branch} could not be read: {e}");
    let odb = repo.odb().map_err(read)?;
    let pointers = pointers_in(&odb, found.files).map_err(read)?;
    let mut paths: Vec<String> = pointers.into_iter().map(|p| p.1).collect();
    paths.sort();
    paths.dedup();
    Ok(paths)
}

/// Make sure that everything the commits `ids` of `clone` need is in the user's
/// repository, before the clone may go, or a save is skipped because a ref has
/// them already: that ref may be of a save that went wrong, or of a version that
/// left contents in Git LFS out. What is missing is brought. No ref that `not`
/// names is taken for a proof, nor one of nanosandbox's own; for `known` see
/// [`bring_but`].
pub(crate) fn complete(
    source: &Repository,
    clone: &CloneGit,
    ids: &[Oid],
    not: &[&str],
    known: Option<Oid>,
) -> Result<(), String> {
    if ids.is_empty() {
        return Ok(());
    }
    few_files();
    let not = |name: &str| name.starts_with("refs/nanosb/") || not.contains(&name);
    let there = || -> Result<bool, String> {
        // Opened anew: `source` still reads packs that were deleted.
        let failed = |e: git2::Error| format!("the project could not be read again: {e}");
        let repo = Repository::open(source.path()).map_err(failed)?;
        let mut theirs = commits_of(&repo, &not)?;
        theirs.extend(known);
        let found = whole_but(&repo, ids, &theirs)?;
        let odb = repo.odb().map_err(failed)?;
        let store = Store::of(&repo);
        for (pointer, path) in pointers_in(&odb, found.files).map_err(failed)? {
            if pointer.size == 0 || clone.has_good(&store, &pointer) {
                continue;
            }
            match clone.has_lfs(&pointer, &path)? {
                true => return Ok(false),
                false => clone.lfs_is_missing(&path),
            }
        }
        Ok(true)
    };
    if there() == Ok(true) {
        return Ok(());
    }
    let wanted: Vec<_> = ids.iter().map(|id| (id.to_string(), *id)).collect();
    bring_but(source, clone, &wanted, &not, known)?.settled(&[])
}

/// libgit2 holds every pack open that it read, and an app that was started from
/// the Finder may have 256 files open.
pub(crate) fn few_files() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    // SAFETY: a plain setting; libgit2 guards what it changes by its own lock.
    ONCE.call_once(|| unsafe {
        let _ = git2::opts::set_mwindow_file_limit(64);
    });
}

/// Put the contents that the new commits point to (Git LFS) into the user's
/// `store`, one after the other: all that are to be had, or none. Returns the
/// new ones, and all that are there now. One that is neither in the clone nor in
/// the project is no reason to keep the clone, which would not bring it back;
/// [`CloneGit::lfs_missing`] knows them. `again`: see [`CloneGit::give_lfs`]
/// (the editor's commit, whose contents were read just now).
pub(crate) fn take_lfs(
    store: &Store,
    clone: &CloneGit,
    pointers: &Pointers,
    again: bool,
) -> Result<(Vec<Pointer>, Vec<Pointer>), String> {
    let mut wanted = Vec::new();
    let mut there = Vec::new();
    let mut seen = HashSet::new();
    let mut total = 0u64;
    for (pointer, path) in pointers {
        // (An empty file has no content.)
        if pointer.size == 0 || !seen.insert(pointer) {
            continue;
        }
        in_time()?;
        if clone.has_good(store, pointer) {
            there.push(pointer.clone());
        } else if clone.has_lfs(pointer, path)? {
            total = total.saturating_add(pointer.size);
            wanted.push((pointer, path));
        } else if clone.lfs_elsewhere() {
            return Err(problem(
                Problem::Lfs,
                format!(
                    "the content (Git LFS) of {path} is not where the clone's git keeps it: its setting lfs.storage names another place"
                ),
            ));
        } else {
            clone.lfs_is_missing(path);
        }
    }
    if total > up_to(lfs_total_max()) {
        return Err(over_a_limit(format!(
            "its new files in Git LFS are {} GB",
            total >> 30
        )));
    }
    let mut taken: Vec<Pointer> = Vec::new();
    for (pointer, path) in wanted {
        let done = in_time().and_then(|()| clone.give_lfs(pointer, path, store, again));
        if let Err(why) = done {
            taken.iter().for_each(|p| store.drop_again(p));
            return Err(why);
        }
        taken.push(pointer.clone());
    }
    store.sync(&taken);
    there.extend(taken.iter().cloned());
    Ok((taken, there))
}

/// A git directory of its own for what comes, in the user's `objects` folder
/// (so that handing over is a rename) under a name that git takes for a
/// temporary one and `git gc` clears away. Git's own is just like it, for what
/// is pushed to a repository.
///
/// It has the user's refs, as they were when it was made, and where the user's
/// history is cut off. The user's objects it sees as an alternate, so an object
/// may be in there that no ref holds and that a `git gc` removes later. None of
/// those is relied on: everything the new commits have in them that the commits
/// of the user's refs do not is put in here, also if the user has it.
struct Side {
    dir: PathBuf,
    /// The user's.
    objects: PathBuf,
}

/// Its name in the `objects` folder, before the process id.
const SIDE: &str = "tmp_objdir-nanosb-";

/// All new files together, as they are when they are checked out.
const TOTAL_MAX: u64 = 64 << 30;

/// [`TOTAL_MAX`] for the contents in Git LFS ([`take_lfs`]).
fn lfs_total_max() -> u64 {
    #[cfg(test)]
    if let Some(most) = LFS_TOTAL_MAX.get() {
        return most;
    }
    TOTAL_MAX
}

impl Drop for Side {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

impl Side {
    fn new(source: &Repository, place: &str, not: &dyn Fn(&str) -> bool) -> Result<Self, String> {
        let made = |e: std::io::Error| format!("a folder to check it in: {e}");
        let objects = source.commondir().join("objects");
        let side = Self {
            dir: objects.join(format!("{SIDE}{place}")),
            objects,
        };
        for d in ["refs", "objects/info", "objects/pack"] {
            std::fs::create_dir_all(side.dir.join(d)).map_err(made)?;
        }
        let write = |name: &str, text: &str| std::fs::write(side.dir.join(name), text);
        write("HEAD", "ref: refs/heads/none\n").map_err(made)?;
        let config = "[core]\n\trepositoryformatversion = 0\n\tbare = true\n\tlongpaths = true\n";
        write("config", config).map_err(made)?;
        let read = |e: git2::Error| format!("the project's branches could not be read: {e}");
        let odb = source.odb().map_err(read)?;
        let mut refs = String::new();
        for r in source.references().map_err(read)?.flatten() {
            let name = String::from_utf8_lossy(r.name_bytes());
            // (One that leads nowhere holds nothing, and git stops at it.)
            let id = r.target().filter(|id| odb.exists(*id));
            if let (Some(id), false) = (id, name.starts_with(INCOMING) || not(&name)) {
                refs.push_str(&format!("{id} {name}\n"));
            }
        }
        write("packed-refs", &refs).map_err(made)?;
        match std::fs::read(source.commondir().join("shallow")) {
            Ok(cut) => std::fs::write(side.dir.join("shallow"), cut).map_err(made)?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(made(e)),
        }
        Ok(side)
    }

    /// It in libgit2: with the user's objects, and those of `clone` if given.
    fn open(&self, clone: Option<&CloneGit>) -> Result<Repository, String> {
        let objects = std::path::absolute(&self.objects).map_err(|e| e.to_string())?;
        let mut others = format!("{}\n", slashes(&objects));
        if let Some(clone) = clone {
            let theirs = clone.git_dir().join("objects");
            others.push_str(&format!("{}\n", slashes(&theirs)));
        }
        std::fs::write(self.dir.join("objects/info/alternates"), others)
            .map_err(|e| format!("a folder to check it in: {e}"))?;
        // (Not `open_bare`, which does not read where the history is cut off.)
        Repository::open(&self.dir).map_err(|e| format!("a folder to check it in: {e}"))
    }

    /// Put in here what `ids` reach in `clone` and the user's refs do not.
    /// Returns all of it, and the LFS pointers in it with the names of their
    /// files.
    fn fill(
        &self,
        clone: &CloneGit,
        ids: &[Oid],
        known: Option<Oid>,
    ) -> Result<(Vec<Oid>, Pointers), String> {
        let failed = |e: git2::Error| format!("it could not be copied: {e}");
        // It alone: libgit2 does not write what it sees somewhere else already.
        let own = Repository::open(&self.dir).map_err(failed)?;
        let own = own.odb().map_err(failed)?;
        let repo = self.open(Some(clone))?;
        let found = whole(&repo, ids)?;
        let sizes = found.files.iter().map(|f| f.size as u64);
        let total = sizes.fold(0, u64::saturating_add);
        if total > up_to(TOTAL_MAX) {
            return Err(over_a_limit(format!(
                "its new files are {} GB",
                total >> 30
            )));
        }
        let mut pack = repo.packbuilder().map_err(failed)?;
        pack.set_threads(0);
        for id in &found.others {
            pack.insert_object(*id, None).map_err(failed)?;
        }
        for NewFile { id, size, path, .. } in &found.files {
            if *size >= big_blob::BIG {
                in_time()?;
                // (The clone's view has only what the user has not.)
                let to = self.dir.join("objects");
                if big_blob::copy(&clone.git_dir().join("objects"), *id, *size, &to, &own)?
                    || big_blob::copy(&self.objects, *id, *size, &to, &own)?
                {
                    continue;
                }
            }
            pack.insert_object(*id, Some(path)).map_err(failed)?;
        }
        in_time()?;
        if pack.object_count() > 0 {
            pack.write(&self.dir.join("objects/pack"), 0)
                .map_err(failed)?;
        }
        let odb = repo.odb().map_err(failed)?;
        let mut objects = found.others;
        objects.extend(found.files.iter().map(|f| f.id));
        let new = match known {
            None => found.files,
            Some(known) => whole_but(&repo, ids, &[known])?.files,
        };
        let pointers = pointers_in(&odb, new).map_err(failed)?;
        Ok((objects, pointers))
    }

    /// Move its objects to the user's. Each file is whole there or not there
    /// at all, and a pack's index, which makes git look at the pack, is last.
    /// They are on the disk when this returns, and new: a clean-up of the
    /// user's removes what no ref holds only when it is old.
    fn hand_over(&self) -> Result<(), String> {
        let failed =
            |e: std::io::Error| io_problem(&e, format!("it could not be put in the project: {e}"));
        let from = self.dir.join("objects");
        let mut files = Vec::new();
        for dir in std::fs::read_dir(&from).map_err(failed)? {
            let dir = dir.map_err(failed)?.file_name();
            if dir == "info" {
                continue;
            }
            for file in std::fs::read_dir(from.join(&dir)).map_err(failed)? {
                files.push(Path::new(&dir).join(file.map_err(failed)?.file_name()));
            }
        }
        files.sort_by_key(|f| f.extension().is_some_and(|e| e == "idx"));
        let mode = self.mode().map_err(failed)?;
        let mut folders = HashSet::from([self.objects.clone()]);
        for file in files {
            let (from, to) = (from.join(&file), self.objects.join(&file));
            // Named after its content: the same one, unless it is damaged. (A
            // loose one may be packed otherwise: then this one is as good.)
            let size = |p: &Path| std::fs::metadata(p).map(|m| m.len()).ok();
            if size(&to).is_some_and(|n| Some(n) == size(&from)) && renew(&to).is_ok() {
                continue;
            }
            settle(&from, &mode).map_err(failed)?;
            if let Some(dir) = to.parent() {
                std::fs::create_dir_all(dir).map_err(failed)?;
                folders.insert(dir.to_path_buf());
            }
            std::fs::rename(&from, &to).map_err(failed)?;
        }
        for dir in folders {
            sync_folder(&dir);
        }
        Ok(())
    }

    /// How git leaves its objects here: read only, for whom the user's umask
    /// lets.
    fn mode(&self) -> std::io::Result<std::fs::Permissions> {
        let mut new = std::fs::OpenOptions::new();
        new.write(true).create(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut new, 0o444);
        let mut mode = new.open(self.dir.join("mode"))?.metadata()?.permissions();
        mode.set_readonly(true);
        Ok(mode)
    }
}

/// Make the file at `path` a new one, on the disk, with `mode`: it may be a copy
/// that kept the time and the mode it had in the clone.
fn settle(path: &Path, mode: &std::fs::Permissions) -> std::io::Result<()> {
    #[cfg(unix)]
    let open = std::os::unix::fs::PermissionsExt::from_mode(0o600);
    #[cfg(not(unix))]
    let open = {
        let mut open = mode.clone();
        #[allow(clippy::permissions_set_readonly_false)]
        open.set_readonly(false);
        open
    };
    std::fs::set_permissions(path, open)?;
    let file = std::fs::OpenOptions::new().write(true).open(path)?;
    file.set_modified(std::time::SystemTime::now())?;
    file.sync_all()?;
    drop(file);
    std::fs::set_permissions(path, mode.clone())
}

/// Make an object the user has a new one, as git does when it is written again.
fn renew(path: &Path) -> std::io::Result<()> {
    let mut open = std::fs::OpenOptions::new();
    #[cfg(not(windows))]
    open.read(true);
    #[cfg(windows)]
    {
        // It is read only, but for this.
        const FILE_WRITE_ATTRIBUTES: u32 = 0x100;
        std::os::windows::fs::OpenOptionsExt::access_mode(&mut open, FILE_WRITE_ATTRIBUTES);
    }
    open.open(path)?.set_modified(std::time::SystemTime::now())
}

/// Have the names in the folder `dir` on the disk. Not every file system can.
pub(crate) fn sync_folder(dir: &Path) {
    let mut open = std::fs::OpenOptions::new();
    #[cfg(not(windows))]
    open.read(true);
    #[cfg(windows)]
    {
        const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
        open.write(true);
        std::os::windows::fs::OpenOptionsExt::custom_flags(&mut open, FILE_FLAG_BACKUP_SEMANTICS);
    }
    let _ = open.open(dir).and_then(|d| d.sync_all());
}

/// Whether the process whose id `place` begins with still runs.
fn still_runs(place: &str) -> bool {
    let pid = place.split('-').next();
    pid.and_then(|p| p.parse::<i32>().ok())
        .is_some_and(nanosb_platform::process::is_alive)
}

/// Remove what a save that was cut short left.
fn sweep(source: &Repository) {
    let objects = source.commondir().join("objects");
    for entry in std::fs::read_dir(objects).into_iter().flatten().flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.strip_prefix(SIDE).is_some_and(|p| !still_runs(p)) {
            let _ = std::fs::remove_dir_all(entry.path());
        }
    }
    Store::of(source).sweep(&still_runs);
    let Ok(all) = source.references_glob(&format!("{INCOMING}*")) else {
        return;
    };
    for mut r in all.flatten() {
        let name = String::from_utf8_lossy(r.name_bytes()).into_owned();
        if !still_runs(&name[INCOMING.len()..]) {
            let _ = r.delete();
        }
    }
}

/// What commits have in them that others have not.
#[derive(Debug, Default)]
struct Found {
    /// Tags, commits, folders.
    others: Vec<Oid>,
    files: Vec<NewFile>,
}

#[derive(Debug)]
struct NewFile {
    id: Oid,
    size: usize,
    /// Where one of the commits has it.
    path: String,
    /// It is a link there.
    link: bool,
}

/// Whether everything the commits `ids` reach is in `source` itself, and is
/// what git makes. What the user's own refs reach is theirs, and is not looked
/// at. Returns the rest.
fn whole(source: &Repository, ids: &[Oid]) -> Result<Found, String> {
    whole_but(source, ids, &commits_of(source, &|_| false)?)
}

/// The commits the refs of `source` hold, but those of a save and those whose
/// name `not` says yes to.
fn commits_of(source: &Repository, not: &dyn Fn(&str) -> bool) -> Result<Vec<Oid>, String> {
    let refs = source
        .references()
        .map_err(|e| format!("the project's branches could not be read: {e}"))?;
    let mut out = Vec::new();
    for r in refs.flatten() {
        let name = String::from_utf8_lossy(r.name_bytes());
        if !name.starts_with(INCOMING) && !not(&name) {
            out.extend(r.peel_to_commit().ok().map(|c| c.id()));
        }
    }
    Ok(out)
}

/// [`whole`], where the commits `theirs` are the user's.
fn whole_but(source: &Repository, ids: &[Oid], theirs: &[Oid]) -> Result<Found, String> {
    let missing = |e: git2::Error| {
        problem(
            Problem::Incomplete,
            format!("its history is not complete: {e}"),
        )
    };
    let mut walk = source.revwalk().map_err(missing)?;
    let mut others = Vec::new();
    for id in ids {
        let mut object = source.find_object(*id, None).map_err(missing)?;
        while let Some(tag) = object.as_tag() {
            others.push(tag.id());
            object = tag.target().map_err(missing)?;
        }
        let commit = object.peel_to_commit().map_err(missing)?;
        walk.push(commit.id()).map_err(missing)?;
    }
    for id in theirs {
        walk.hide(*id).map_err(missing)?;
    }
    let odb = source.odb().map_err(missing)?;
    let mut trees = Trees {
        odb,
        seen: HashSet::new(),
        files: HashMap::new(),
    };
    for id in walk {
        in_time()?;
        let commit = source.find_commit(id.map_err(missing)?).map_err(missing)?;
        // Only what differs from its first parent, which is the user's, or is
        // looked at itself.
        let before = match commit.parent_id(0) {
            Ok(p) => Some(source.find_commit(p).map_err(missing)?.tree_id()),
            Err(_) => None,
        };
        for parent in commit.parent_ids() {
            source.find_commit(parent).map_err(missing)?;
        }
        trees.check(commit.tree_id(), before)?;
        others.push(commit.id());
    }
    let folders: HashSet<Oid> = trees.seen.iter().map(|s| s.0).collect();
    others.extend(folders);
    Ok(Found {
        others,
        files: trees.files.into_values().collect(),
    })
}

/// Whether git itself reads all of that, as it will at every fetch, push and
/// `gc` of the user's: [`whole`] says what git makes, this what git takes.
/// Skipped when git is not installed.
///
/// Nothing may depend on it: [`whole`] alone has to find what is wrong.
fn git_reads(source: &Repository, ids: &[Oid]) -> Result<(), String> {
    let git = || {
        let mut c = Command::new("git");
        nanosb_platform::process::command_no_window(&mut c);
        nanosb_platform::process::no_inherited_fds(&mut c);
        for (name, _) in std::env::vars_os() {
            if name.to_string_lossy().starts_with("GIT_") {
                c.env_remove(name);
            }
        }
        // It neither asks a remote for what is missing nor passes it over.
        c.env("GIT_NO_LAZY_FETCH", "1")
            .env("GIT_NO_REPLACE_OBJECTS", "1")
            .args(["-c", "protocol.allow=never", "-c", "core.fsmonitor=false"])
            .arg("--git-dir")
            .arg(source.path())
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::piped());
        c
    };
    let there = git().arg("--version").stdin(Stdio::null()).output();
    #[cfg(test)]
    let there = match WITHOUT_GIT.get() {
        true => Err(std::io::ErrorKind::NotFound.into()),
        false => there,
    };
    if !there.is_ok_and(|o| o.status.success()) {
        return Ok(());
    }
    let failed = |e: std::io::Error| format!("git could not check its history: {e}");
    let mut child = git()
        .args(["rev-list", "--objects", "--quiet", "--stdin", "--not"])
        .arg(format!("--exclude={INCOMING}*"))
        .arg("--all")
        .spawn()
        .map_err(failed)?;
    let mut asked = String::new();
    for id in ids {
        asked.push_str(&format!("{id}\n"));
    }
    if let Some(mut to) = child.stdin.take() {
        // It may have ended already, and says why.
        let _ = to.write_all(asked.as_bytes());
    }
    let out = child.wait_with_output().map_err(failed)?;
    if out.status.success() {
        return Ok(());
    }
    let said = String::from_utf8_lossy(&out.stderr);
    Err(format!(
        "its history is not complete, or not what git makes: git says \"{}\"",
        said.lines().last().unwrap_or("nothing").trim()
    ))
}

struct Trees<'r> {
    odb: git2::Odb<'r>,
    /// Folders, each with the one it was compared with: against another one,
    /// other things in it are new (a revert has the same folder again).
    seen: HashSet<(Oid, Option<Oid>)>,
    files: HashMap<Oid, NewFile>,
}

impl Trees<'_> {
    /// Look at the folder `new`, but for what `old` has too.
    fn check(&mut self, new: Oid, old: Option<Oid>) -> Result<(), String> {
        let missing = |e: git2::Error| {
            problem(
                Problem::Incomplete,
                format!("its history is not complete: a file: {e}"),
            )
        };
        let mut todo = vec![(String::new(), new, old)];
        while let Some((at, new, old)) = todo.pop() {
            if Some(new) == old || !self.seen.insert((new, old)) {
                continue;
            }
            let was: HashMap<Vec<u8>, (Vec<u8>, Oid)> = match old {
                // The user's own, or looked at already.
                Some(old) => self
                    .read(old)?
                    .into_iter()
                    .map(|e| (e.0, (e.1, e.2)))
                    .collect(),
                None => HashMap::new(),
            };
            let mut names = HashSet::new();
            for (name, mode, id) in self.read(new)? {
                if !good_name(&name) || !names.insert(name.clone()) {
                    return Err(odd_entry(&name));
                }
                let before = was.get(&name);
                if before.is_some_and(|b| b.0 == mode && b.1 == id) {
                    continue;
                }
                match &*mode {
                    // A folder.
                    TREE => {
                        let at = format!("{at}{}/", String::from_utf8_lossy(&name));
                        // (Some old programs wrote `040000`.)
                        let old = before.filter(|b| b.0.ends_with(TREE)).map(|b| b.1);
                        todo.push((at, id, old));
                    }
                    // A submodule's commit: it is in no repository but its own.
                    GITLINK => {}
                    m if BLOBS.contains(&m) => {
                        // (The same content as a file counts over a link's.)
                        let link = &*mode == b"120000";
                        if self.files.get(&id).is_some_and(|f| link || !f.link) {
                            continue;
                        }
                        let (size, kind) = self.odb.read_header(id).map_err(missing)?;
                        if kind != ObjectType::Blob {
                            return Err(odd_entry(&name));
                        }
                        let path = format!("{at}{}", String::from_utf8_lossy(&name));
                        let new = NewFile {
                            id,
                            size,
                            path,
                            link,
                        };
                        self.files.insert(id, new);
                    }
                    _ => return Err(odd_entry(&name)),
                }
            }
        }
        Ok(())
    }

    /// The entries of tree `id`.
    fn read(&self, id: Oid) -> Result<Vec<Entry>, String> {
        let missing = |e: git2::Error| {
            problem(
                Problem::Incomplete,
                format!("its history is not complete: {e}"),
            )
        };
        let odd = || "it has a folder git did not make".to_string();
        let (size, kind) = self.odb.read_header(id).map_err(missing)?;
        if kind != ObjectType::Tree || size as u64 > up_to(TREE_MAX) {
            return Err(odd());
        }
        let object = self.odb.read(id).map_err(missing)?;
        let mut rest = object.data();
        let mut out = Vec::new();
        while !rest.is_empty() {
            let space = rest.iter().position(|b| *b == b' ').ok_or_else(odd)?;
            let nul = rest.iter().position(|b| *b == 0).ok_or_else(odd)?;
            if nul < space + 1 || rest.len() < nul + 21 {
                return Err(odd());
            }
            let id = Oid::from_bytes(&rest[nul + 1..nul + 21]).map_err(|_| odd())?;
            out.push((rest[space + 1..nul].to_vec(), rest[..space].to_vec(), id));
            rest = &rest[nul + 21..];
        }
        Ok(out)
    }
}

fn odd_entry(name: &[u8]) -> String {
    let name = String::from_utf8_lossy(name);
    format!("it has a folder with an entry git does not make ({name})")
}

/// Whether git would put `name` in a tree: not one that leads out of its
/// folder, nor any that some file system takes for `.git`.
fn good_name(name: &[u8]) -> bool {
    if name.is_empty() || name.contains(&b'/') || name == b"." || name == b".." {
        return false;
    }
    let shown = String::from_utf8_lossy(name);
    // HFS+ leaves these out, NTFS what is at the end or after a colon.
    let plain: String = shown
        .chars()
        .filter(|c| {
            !matches!(c, '\u{200c}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{206a}'..='\u{206f}' | '\u{feff}')
        })
        .collect();
    let plain = plain.split(':').next().unwrap_or("");
    let plain = plain.trim_end_matches([' ', '.']).to_lowercase();
    plain != ".git" && plain != "git~1"
}

#[cfg(test)]
thread_local! {
    /// As if git were not installed, on this thread.
    pub(crate) static WITHOUT_GIT: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// A smaller [`TOTAL_MAX`] for the contents in Git LFS, on this thread.
    pub(crate) static LFS_TOTAL_MAX: std::cell::Cell<Option<u64>> = const { std::cell::Cell::new(None) };
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every entry of a tree is what its mode says, with a mode git writes.
    #[test]
    fn an_entry_is_what_its_mode_says() {
        let tmp = tempfile::tempdir().unwrap();
        let repo = Repository::init(tmp.path()).unwrap();
        let odb = repo.odb().unwrap();
        let by = git2::Signature::now("t", "t@t").unwrap();
        let blob = odb.write(ObjectType::Blob, b"b").unwrap();
        let tree_of = |mode: &str, id: Oid| {
            let mut bytes = format!("{mode} entry\0").into_bytes();
            bytes.extend(id.as_bytes());
            odb.write(ObjectType::Tree, &bytes).unwrap()
        };
        let commit = |tree: Oid| {
            let who = "t <t@t> 1 +0000";
            let raw = format!("tree {tree}\nauthor {who}\ncommitter {who}\n\nm");
            odb.write(ObjectType::Commit, raw.as_bytes()).unwrap()
        };
        let tree = tree_of("100644", blob);
        let tag = {
            let object = repo.find_object(commit(tree), None).unwrap();
            repo.tag_annotation_create("t", &object, &by, "m").unwrap()
        };
        let missing = Oid::from_str(&"1".repeat(40)).unwrap();
        for (mode, id, good) in [
            ("100644", blob, true),
            ("100755", blob, true),
            ("100664", blob, true),
            ("120000", blob, true),
            ("40000", tree, true),
            ("160000", missing, true),
            ("100644", tree, false),
            ("100755", commit(tree), false),
            ("120000", tag, false),
            ("100644", missing, false),
            ("40000", blob, false),
            ("40000", missing, false),
            ("100600", blob, false),
            ("140000", blob, false),
            ("0", blob, false),
            ("+100644", blob, false),
            ("+40000", tree, false),
            ("040000", tree, false),
            (" 100644", blob, false),
            ("200000000100644", blob, false),
            ("100648", blob, false),
            ("", blob, false),
        ] {
            let at = commit(tree_of(mode, id));
            let ok = whole(&repo, &[at]);
            assert_eq!(ok.is_ok(), good, "{mode} {id}: {ok:?}");
            // What git can't read (a mode it can't parse, what is missing) it
            // says itself; it takes much that it does not make.
            let unreadable = ["", "+100644", "+40000", " 100644", "100648"];
            let git = git_reads(&repo, &[at]);
            if good {
                git.unwrap();
            } else if unreadable.contains(&mode) || id == missing {
                let why = git.expect_err(mode);
                assert!(why.contains("git says"), "{mode}: {why}");
            }
        }
    }

    /// A folder that comes again, as after a revert: what it had new the first
    /// time is found all the same.
    #[test]
    fn a_folder_that_comes_again_hides_nothing() {
        let tmp = tempfile::tempdir().unwrap();
        let repo = Repository::init(tmp.path()).unwrap();
        let odb = repo.odb().unwrap();
        let blob = |text: &str| odb.write(ObjectType::Blob, text.as_bytes()).unwrap();
        let tree = |entries: &[(&str, Oid)]| {
            let mut bytes = Vec::new();
            for (name, id) in entries {
                bytes.extend(format!("100644 {name}\0").into_bytes());
                bytes.extend(id.as_bytes());
            }
            odb.write(ObjectType::Tree, &bytes).unwrap()
        };
        let commit = |tree: Oid, parent: Option<Oid>, n: u32| {
            let who = format!("t <t@t> {n} +0000");
            let parent = parent.map_or(String::new(), |p| format!("parent {p}\n"));
            let raw = format!("tree {tree}\n{parent}author {who}\ncommitter {who}\n\nm");
            odb.write(ObjectType::Commit, raw.as_bytes()).unwrap()
        };
        let (old, f, g) = (blob("old"), blob("f"), blob("g"));
        let first = commit(tree(&[("a", old)]), None, 1);
        repo.reference("refs/heads/main", first, false, "").unwrap();
        let with_f = tree(&[("a", old), ("f", f)]);
        let second = commit(with_f, Some(first), 2);
        let third = commit(tree(&[("a", old), ("f", f), ("g", g)]), Some(second), 3);
        let reverted = commit(with_f, Some(third), 4);
        let found = whole(&repo, &[reverted]).unwrap();
        let mut files: Vec<_> = found.files.iter().map(|n| &*n.path).collect();
        files.sort();
        assert_eq!(files, ["f", "g"]);
        // And it is missed when it is not there.
        let gone = f.to_string();
        let gone = tmp
            .path()
            .join(".git/objects")
            .join(&gone[..2])
            .join(&gone[2..]);
        std::fs::remove_file(gone).unwrap();
        let repo = Repository::open(tmp.path()).unwrap();
        assert!(whole(&repo, &[reverted]).is_err());
    }

    /// What is in the user's own history is theirs, also what no git of today
    /// writes: work on top of it is taken.
    #[test]
    fn old_modes_in_the_users_history_are_no_ones_fault() {
        let tmp = tempfile::tempdir().unwrap();
        let repo = Repository::init(tmp.path()).unwrap();
        let odb = repo.odb().unwrap();
        let blob = odb.write(ObjectType::Blob, b"b").unwrap();
        let tree = |entries: &[(&str, &str, Oid)]| {
            let mut bytes = Vec::new();
            for (mode, name, id) in entries {
                bytes.extend(format!("{mode} {name}\0").into_bytes());
                bytes.extend(id.as_bytes());
            }
            odb.write(ObjectType::Tree, &bytes).unwrap()
        };
        let commit = |tree: Oid, parent: Option<Oid>| {
            let who = "t <t@t> 1 +0000";
            let parent = parent.map_or(String::new(), |p| format!("parent {p}\n"));
            let raw = format!("tree {tree}\n{parent}author {who}\ncommitter {who}\n\nm");
            odb.write(ObjectType::Commit, raw.as_bytes()).unwrap()
        };
        let old = tree(&[("100600", "x", blob)]);
        let first = commit(
            tree(&[
                ("040000", "a", old),
                ("040000", "b", old),
                ("100600", "f", blob),
            ]),
            None,
        );
        repo.reference("refs/heads/main", first, false, "").unwrap();
        // One folder with a new file, all else as git writes it back.
        let new = tree(&[("100644", "new", blob), ("100644", "x", blob)]);
        let then = commit(
            tree(&[
                ("40000", "a", new),
                ("40000", "b", old),
                ("100644", "f", blob),
            ]),
            Some(first),
        );
        whole(&repo, &[then]).unwrap();
        git_reads(&repo, &[then]).unwrap();
        // The same entries in a history that is not the user's.
        assert!(whole(&repo, &[commit(old, Some(first))]).is_err());
    }
}
