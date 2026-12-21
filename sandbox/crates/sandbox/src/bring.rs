//! Bringing a sandbox's commits into the user's repository.
//!
//! What a sandbox says about its history may be wrong, by accident or not: a
//! commit whose parent is missing, a list of commits where its history is cut
//! off, a tree git would never make. So nothing is fetched to where it stays:
//! it goes to a ref of its own first, is checked there to be whole in the
//! user's repository alone, and only then are the real refs written.

use std::collections::{HashMap, HashSet};
use std::io::Write;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use git2::{ObjectType, Oid, Repository};

use crate::clone_git::CloneGit;

/// Where fetched commits wait.
const INCOMING: &str = "refs/nanosb-incoming/";

/// An entry of a tree: name, mode as it is written there, object.
type Entry = (Vec<u8>, Vec<u8>, Oid);
const TREE: &[u8] = b"40000";
/// A submodule's commit.
const GITLINK: &[u8] = b"160000";
/// A file's or a link's; `100664` git once wrote.
const BLOBS: [&[u8]; 4] = [b"100644", b"100755", b"100664", b"120000"];

/// The largest folder listing taken (git's own are far below).
const TREE_MAX: usize = 64 << 20;

/// Commits that are in the user's repository, whole, until this is dropped:
/// the refs that hold them go then.
pub(crate) struct Incoming<'r> {
    repo: &'r Repository,
    refs: Vec<String>,
}

impl Drop for Incoming<'_> {
    fn drop(&mut self) {
        for name in &self.refs {
            if let Ok(mut r) = self.repo.find_reference(name) {
                let _ = r.delete();
            }
        }
    }
}

/// Fetch each `(ref in the clone, what it holds)` of `wanted` into `source`,
/// nothing else, and check it. `within`: how long the fetch may take.
pub(crate) fn bring<'r>(
    source: &'r Repository,
    clone: &CloneGit,
    wanted: &[(String, Oid)],
    within: Option<Duration>,
) -> Result<Incoming<'r>, String> {
    sweep(source);
    let place = format!(
        "{INCOMING}{}-{}",
        std::process::id(),
        uuid::Uuid::new_v4().simple()
    );
    let incoming = Incoming {
        repo: source,
        refs: (0..wanted.len()).map(|n| format!("{place}/{n}")).collect(),
    };
    let specs: Vec<String> = wanted
        .iter()
        .zip(&incoming.refs)
        .map(|((from, _), to)| format!("{from}:{to}"))
        .collect();
    let until = within.map(|w| Instant::now() + w);
    let mut callbacks = git2::RemoteCallbacks::new();
    callbacks.transfer_progress(move |_| until.is_none_or(|t| Instant::now() < t));
    let mut options = git2::FetchOptions::new();
    // Without this git adds the clone's tags to the user's.
    options
        .download_tags(git2::AutotagOption::None)
        .update_fetchhead(false)
        .remote_callbacks(callbacks);
    source
        .remote_anonymous(&clone.git_dir().to_string_lossy())
        .and_then(|mut remote| remote.fetch(&specs, Some(&mut options), None))
        .map_err(|e| match until {
            Some(t) if Instant::now() >= t => "it took too long".to_string(),
            _ => e.to_string(),
        })?;
    for ((from, id), name) in wanted.iter().zip(&incoming.refs) {
        match source.refname_to_id(name) {
            Ok(got) if got == *id => {}
            Ok(got) => return Err(format!("{from} came as {got}, not {id}")),
            Err(e) => return Err(format!("{from} did not come: {e}")),
        }
    }
    let ids: Vec<Oid> = wanted.iter().map(|(_, id)| *id).collect();
    whole(source, &ids)?;
    git_reads(source, &ids)?;
    Ok(incoming)
}

/// Remove what a save that was cut short left.
fn sweep(source: &Repository) {
    let Ok(all) = source.references_glob(&format!("{INCOMING}*")) else {
        return;
    };
    for mut r in all.flatten() {
        let name = String::from_utf8_lossy(r.name_bytes()).into_owned();
        let pid = name[INCOMING.len()..].split('-').next();
        let runs = pid
            .and_then(|p| p.parse::<i32>().ok())
            .is_some_and(nanosb_platform::process::is_alive);
        if !runs {
            let _ = r.delete();
        }
    }
}

/// Whether everything the commits `ids` reach is in `source` itself, and is
/// what git makes. What the user's own refs reach is theirs, and is not looked
/// at.
fn whole(source: &Repository, ids: &[Oid]) -> Result<(), String> {
    let missing = |e: git2::Error| format!("its history is not complete: {e}");
    let mut walk = source.revwalk().map_err(missing)?;
    for id in ids {
        let commit = source
            .find_object(*id, None)
            .and_then(|o| o.peel_to_commit())
            .map_err(missing)?;
        walk.push(commit.id()).map_err(missing)?;
    }
    for r in source.references().map_err(missing)?.flatten() {
        if !r.name_bytes().starts_with(INCOMING.as_bytes()) {
            if let Ok(c) = r.peel_to_commit() {
                walk.hide(c.id()).map_err(missing)?;
            }
        }
    }
    let odb = source.odb().map_err(missing)?;
    let mut trees = Trees {
        odb,
        seen: HashSet::new(),
    };
    for id in walk {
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
    }
    Ok(())
}

/// Whether git itself reads all of that, as it will at every fetch, push and
/// `gc` of the user's: [`whole`] says what git makes, this what git takes. It
/// does not run where there is no git to be harmed.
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
    seen: HashSet<Oid>,
}

impl Trees<'_> {
    fn check(&mut self, new: Oid, old: Option<Oid>) -> Result<(), String> {
        let missing = |e: git2::Error| format!("its history is not complete: a file: {e}");
        let mut todo = vec![(new, old)];
        while let Some((new, old)) = todo.pop() {
            if Some(new) == old || !self.seen.insert(new) {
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
                        // (Some old programs wrote `040000`.)
                        let old = before.filter(|b| b.0.ends_with(TREE)).map(|b| b.1);
                        todo.push((id, old));
                    }
                    // A submodule's commit: it is in no repository but its own.
                    GITLINK => {}
                    m if BLOBS.contains(&m) => {
                        let (_, kind) = self.odb.read_header(id).map_err(missing)?;
                        if kind != ObjectType::Blob {
                            return Err(odd_entry(&name));
                        }
                    }
                    _ => return Err(odd_entry(&name)),
                }
            }
        }
        Ok(())
    }

    /// The entries of tree `id`.
    fn read(&self, id: Oid) -> Result<Vec<Entry>, String> {
        let missing = |e: git2::Error| format!("its history is not complete: {e}");
        let odd = || "it has a folder git did not make".to_string();
        let (size, kind) = self.odb.read_header(id).map_err(missing)?;
        if kind != ObjectType::Tree || size > TREE_MAX {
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
