//! The conversations that agents save: where each agent's store is, and a private copy
//! of one that only the sandbox can read.
//!
//! Without a home volume a store is in the sandbox's `state/` on the host and is read
//! there. In a home volume it is on a disk that the host never reads, so the running
//! sandbox is asked, over the channel that commands and files use ([`Guest`]). What it
//! answers comes from whatever runs in it, so
//!
//! - the list is one line of a fixed shape for each file, at most [`MAX_LIST`] bytes, and
//!   a line that is not is left out;
//! - a name is taken only of letters, digits and a few signs ([`plain`]), so that no name
//!   leads out of the copy;
//! - no link is listed, and no folder that is reached through one;
//! - at most [`MAX_FILES`] files, [`MAX_FILE`] bytes of each, [`MAX_DATABASE`] of a
//!   database and [`MAX_COPY`] in all are copied, the newest first.
//!
//! The copy ([`Copy`]) is a folder for the user alone, laid out as the sandbox's own, so
//! the same readers read both. It goes with the program that made it.

use std::collections::HashMap;
use std::path::{Component, Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

use nanosb_client::SandboxClient;
use runtime_config::GUEST_HOME;
use sandbox::AgentType;

/// The most a sandbox may answer to [`script`].
pub const MAX_LIST: usize = 2 << 20;
/// The most conversation files that are copied.
pub const MAX_FILES: usize = 400;
/// The most of one file. (One byte more is copied, so that a reader sees that there is.)
pub const MAX_FILE: u64 = 8 << 20;
/// The most a database and its `-wal` may have, each.
pub const MAX_DATABASE: u64 = 64 << 20;
/// The most a copy has.
pub const MAX_COPY: u64 = 512 << 20;
/// About how much one [`Copy::update`] reads; the next one goes on.
pub const MAX_UPDATE: u64 = 64 << 20;
/// How much is read at a time.
const PART: u64 = 8 << 20;
/// How long the sandbox has for its list.
const LIST_TIME: Duration = Duration::from_secs(10);

/// What is said where a store is in the home volume of a sandbox that does not run.
pub const NOT_RUNNING: &str =
    "The conversations are in the project's home volume. Start the sandbox to see them.";

/// Which files of a store folder hold conversations.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Files {
    /// `<id>.jsonl` in the folder itself, not a sub-agent's `agent-*`.
    Jsonl,
    /// `**/rollout-*.jsonl` (Codex).
    Rollouts,
    /// Codex's `session_index.jsonl` (the titles).
    CodexIndex,
    /// `<project>/chats/*.jsonl` / `.json`, `<project>/.project_root` (Gemini).
    GeminiChats,
    /// `<chat>/store.db` with its `-wal`, and a chat folder (Cursor).
    CursorChats,
    /// This database and its `-wal` (its `-shm` changes on every read).
    Database(&'static str),
}

impl Files {
    /// How many folders down they are.
    pub fn depth(self) -> usize {
        match self {
            Files::Jsonl | Files::CodexIndex | Files::Database(_) => 0,
            Files::CursorChats => 1,
            Files::GeminiChats => 2,
            Files::Rollouts => 4,
        }
    }

    /// Whether a change at `rel` (under the folder) can alter the list.
    pub fn counts(self, rel: &Path) -> bool {
        let parts: Vec<_> = rel
            .components()
            .filter_map(|c| match c {
                Component::Normal(p) => Some(p.to_string_lossy()),
                _ => None,
            })
            .collect();
        let parts: Vec<&str> = parts.iter().map(|p| p.as_ref()).collect();
        let db = |name: &str, db: &str| {
            name.strip_prefix(db)
                .is_some_and(|r| matches!(r, "" | "-wal"))
        };
        match (self, parts.as_slice()) {
            (Files::Jsonl, [f]) => f.ends_with(".jsonl") && !f.starts_with("agent-"),
            (Files::Rollouts, [.., f]) => f.starts_with("rollout-") && f.ends_with(".jsonl"),
            (Files::CodexIndex, [f]) => *f == "session_index.jsonl",
            (Files::GeminiChats, [_, "chats", f]) => f.ends_with(".jsonl") || f.ends_with(".json"),
            (Files::GeminiChats, [_, ".project_root"]) => true,
            (Files::CursorChats, [_]) => true,
            (Files::CursorChats, [_, f]) => db(f, "store.db"),
            (Files::Database(name), [f]) => db(f, name),
            _ => false,
        }
    }
}

/// A folder in which an agent keeps conversations.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Store {
    /// From the home of the sandbox.
    pub guest: String,
    /// From the sandbox's `state/`.
    pub state: PathBuf,
    pub files: Files,
}

/// The stores of `agent` for its conversations in the working folder `cwd`. None for an
/// agent that lists no conversations, or keeps them in the project (Crush). They need not
/// exist yet.
pub fn stores(agent: AgentType, cwd: &str) -> Vec<Store> {
    let own = sandbox::deploy::agent_state_prefixes(agent);
    let at = |guest: String, files: Files| -> Option<Store> {
        // `state/` has a folder for each folder of the agent that is mounted.
        let mounted = own.iter().find(|dir| Path::new(&guest).starts_with(dir))?;
        let rest = guest[mounted.len()..].trim_start_matches('/');
        let state = Path::new(&mounted.replace('/', "_")).join(rest);
        Some(Store {
            guest,
            state,
            files,
        })
    };
    let all = match agent {
        AgentType::Claude | AgentType::OhMyClaude => vec![at(
            format!(".claude/projects/{}", claude_project_key(cwd)),
            Files::Jsonl,
        )],
        AgentType::Codex | AgentType::OhMyCodex => vec![
            at(".codex/sessions".into(), Files::Rollouts),
            at(".codex".into(), Files::CodexIndex),
        ],
        AgentType::Gemini => vec![at(".gemini/tmp".into(), Files::GeminiChats)],
        AgentType::OhMyOpenAgent => vec![at(
            format!(".omo/agent/sessions/{}", omo_session_key(cwd)),
            Files::Jsonl,
        )],
        AgentType::Opencode => vec![at(
            ".local/share/opencode".into(),
            Files::Database("opencode.db"),
        )],
        AgentType::Goose => vec![at(
            ".local/share/goose/sessions".into(),
            Files::Database("sessions.db"),
        )],
        AgentType::Cursor => vec![at(
            format!(".cursor/chats/{}", md5_hex(cwd.as_bytes())),
            Files::CursorChats,
        )],
        AgentType::Crush | AgentType::Aider => Vec::new(),
    };
    all.into_iter().flatten().collect()
}

/// The guest folder the agent of the sandbox in `sandbox_dir` runs in: `config.json`'s
/// `workdir`, else the guest home.
pub fn workdir(sandbox_dir: &Path) -> String {
    std::fs::read(sandbox_dir.join("config.json"))
        .ok()
        .and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok())
        .and_then(|v| v.get("workdir")?.as_str().map(str::to_string))
        .filter(|w| !w.is_empty())
        .unwrap_or_else(|| GUEST_HOME.to_string())
}

/// Whether the sandbox in `sandbox_dir` has the conversations of `agent`, its own, in its
/// home volume, and not in its `state/`.
pub fn in_home(sandbox_dir: &Path, agent: AgentType) -> bool {
    let folders = sandbox::deploy::home_conversations(agent);
    let there =
        |home: runtime_config::Mount| folders.iter().any(|f| home.on_top.iter().any(|t| t == f));
    crate::home_volume::recorded(sandbox_dir).is_some_and(there)
}

/// Claude Code's project key for `cwd`: every non-alphanumeric character
/// becomes `-` (`/home/developer` → `-home-developer`).
pub fn claude_project_key(cwd: &str) -> String {
    cwd.chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect()
}

/// Oh My OpenAgent's sessions folder name for `cwd` (its session manager:
/// the leading separator dropped, `/`, `\\` and `:` as `-`, between `--`).
pub fn omo_session_key(cwd: &str) -> String {
    let trimmed = cwd.strip_prefix(['/', '\\']).unwrap_or(cwd);
    format!("--{}--", trimmed.replace(['/', '\\', ':'], "-"))
}

/// MD5 of `data` as lower-case hex (Cursor names a cwd's chats folder by
/// it). Small enough to keep here rather than add a crate for one digest.
pub fn md5_hex(data: &[u8]) -> String {
    const S: [u32; 64] = [
        7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22, 5, 9, 14, 20, 5, 9, 14, 20, 5,
        9, 14, 20, 5, 9, 14, 20, 4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23, 6, 10,
        15, 21, 6, 10, 15, 21, 6, 10, 15, 21, 6, 10, 15, 21,
    ];
    let k: Vec<u32> = (0..64)
        .map(|i| ((i as f64 + 1.0).sin().abs() * 4_294_967_296.0) as u32)
        .collect();
    let mut msg = data.to_vec();
    let bits = (data.len() as u64).wrapping_mul(8);
    msg.push(0x80);
    while msg.len() % 64 != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bits.to_le_bytes());
    let (mut a0, mut b0, mut c0, mut d0) =
        (0x67452301u32, 0xefcdab89u32, 0x98badcfeu32, 0x10325476u32);
    for chunk in msg.chunks(64) {
        let m: Vec<u32> = chunk
            .chunks(4)
            .map(|w| u32::from_le_bytes([w[0], w[1], w[2], w[3]]))
            .collect();
        let (mut a, mut b, mut c, mut d) = (a0, b0, c0, d0);
        for i in 0..64 {
            let (f, g) = match i / 16 {
                0 => ((b & c) | (!b & d), i),
                1 => ((d & b) | (!d & c), (5 * i + 1) % 16),
                2 => (b ^ c ^ d, (3 * i + 5) % 16),
                _ => (c ^ (b | !d), (7 * i) % 16),
            };
            let f = f.wrapping_add(a).wrapping_add(k[i]).wrapping_add(m[g]);
            a = d;
            d = c;
            c = b;
            b = b.wrapping_add(f.rotate_left(S[i]));
        }
        a0 = a0.wrapping_add(a);
        b0 = b0.wrapping_add(b);
        c0 = c0.wrapping_add(c);
        d0 = d0.wrapping_add(d);
    }
    [a0, b0, c0, d0]
        .iter()
        .flat_map(|w| w.to_le_bytes())
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// The sandbox that is asked.
pub trait Guest {
    /// What `script` prints when it runs as the sandbox's user, at most `max` bytes.
    fn run(&self, script: &str, max: usize) -> Result<String, String>;
    /// `len` bytes of the file `path` from `offset`, or up to its end.
    fn read(&self, path: &str, offset: u64, len: u64) -> Result<Vec<u8>, String>;
    fn remove(&self, path: &str) -> Result<(), String>;
}

/// A sandbox that runs.
pub struct Running {
    name: String,
    client: SandboxClient,
}

impl Running {
    /// The sandbox in `sandbox_dir`; [`NOT_RUNNING`] when it does not run.
    pub fn in_dir(sandbox_dir: &Path) -> Result<Self, String> {
        let name = sandbox_dir.file_name().unwrap_or_default();
        let name = name.to_string_lossy().into_owned();
        let supervisor = crate::supervisor::client::SupervisorClient::at(sandbox_dir.into());
        if !supervisor.is_running() {
            return Err(NOT_RUNNING.into());
        }
        let client = SandboxClient::for_sandbox(&name).map_err(|e| e.to_string())?;
        Ok(Self { name, client })
    }
}

impl Guest for Running {
    fn run(&self, script: &str, max: usize) -> Result<String, String> {
        let mut req = nanosb_protocol::ExecRequest::new(script);
        req.name = Some(self.name.clone());
        req.shell = true;
        req.workload_user = true;
        req.timeout_secs = Some(LIST_TIME.as_secs());
        let (mut out, mut over) = (String::new(), false);
        let until = Instant::now() + LIST_TIME;
        let sandbox = self.client.sandbox(self.name.clone());
        let done = sandbox.exec_stream_with_input_until(req, "", until, |event| {
            if let nanosb_protocol::GuestEvent::Stdout { data } = event {
                over = out.len() + data.len() > max;
                if !over {
                    out.push_str(&data);
                }
            }
            !over
        });
        match done {
            _ if over => Err("the sandbox's answer is too long".into()),
            Err(e) => Err(e.to_string()),
            Ok(_) => Ok(out),
        }
    }

    fn read(&self, path: &str, offset: u64, len: u64) -> Result<Vec<u8>, String> {
        let sandbox = self.client.sandbox(self.name.clone());
        let read = sandbox.fs_read_range(path, offset, len);
        read.map_err(|e| e.to_string())
    }

    fn remove(&self, path: &str) -> Result<(), String> {
        let sandbox = self.client.sandbox(self.name.clone());
        sandbox.fs_remove(path).map_err(|e| e.to_string())
    }
}

/// What tells a file from what it was: as the sandbox says it, only compared.
type Stamp = String;

/// A file that the sandbox lists.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Listed {
    /// From the store's folder.
    rel: String,
    size: u64,
    modified: SystemTime,
    stamp: Stamp,
}

/// POSIX `sh` with `find` and `stat`, which every agent image has (GNU or BusyBox): for
/// each store `STORE`, then a line for each file, `size|seconds|time|inode|changed|name`.
/// `LINK`: its folder is reached through a link. A store that is not there has no files.
fn script(stores: &[Store]) -> String {
    let mut out = String::from("s() {\necho STORE\n[ -d \"$1\" ] || return 0\n");
    out += "[ \"$(cd \"$1\" && pwd -P)\" = \"$1\" ] || { echo LINK; return 0; }\n";
    out +=
        "(cd \"$1\" && find . -maxdepth \"$2\" -type f -exec stat -c '%s|%Y|%y|%i|%Z|%n' {} +)\n";
    out += "}\n{\n";
    for store in stores {
        let depth = store.files.depth() + 1;
        out += &format!("s '{GUEST_HOME}/{}' {depth}\n", store.guest);
    }
    // One that is cut has no `END`.
    out + &format!("echo END\n}} 2>/dev/null | head -c {MAX_LIST}\n")
}

/// Whether every part of the path `rel` is a plain name: it stays in its folder, on every
/// system.
fn plain(rel: &str) -> bool {
    let part = |p: &str| {
        !p.is_empty()
            && p.len() <= 200
            && !p.trim_matches('.').is_empty()
            && !p.ends_with('.')
            && p.bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"-_.@+=,".contains(&b))
    };
    rel.split('/').count() <= 8 && rel.split('/').all(part)
}

/// What `guest` has in `stores`: [`parse`].
fn list(guest: &dyn Guest, stores: &[Store]) -> Result<(Vec<Vec<Listed>>, bool), String> {
    // A byte that is no text comes as three.
    parse(&guest.run(&script(stores), 3 * MAX_LIST)?, stores)
}

/// The answer to [`script`]: the files of each store, and whether it was cut.
fn parse(out: &str, stores: &[Store]) -> Result<(Vec<Vec<Listed>>, bool), String> {
    let mut all: Vec<Vec<Listed>> = Vec::new();
    let mut whole = false;
    // Without the end of a line, the line is not all there.
    for line in out
        .split_inclusive('\n')
        .filter_map(|l| l.strip_suffix('\n'))
    {
        match (line, all.last_mut()) {
            ("STORE", _) => all.push(Vec::new()),
            ("END", _) => whole = true,
            ("LINK", Some(_)) => {
                let store = stores.get(all.len() - 1).map_or("", |s| &s.guest);
                return Err(format!("~/{store} is reached through a link"));
            }
            (line, Some(files)) => files.extend(listed(line)),
            _ => {}
        }
    }
    if all.len() > stores.len() || (whole && all.len() != stores.len()) {
        return Err("the sandbox's list is damaged".into());
    }
    if !whole && out.len() < MAX_LIST {
        return Err("the sandbox did not finish its list".into());
    }
    all.resize(stores.len(), Vec::new());
    for (files, store) in all.iter_mut().zip(stores) {
        files.retain(|f| store.files.counts(Path::new(&f.rel)));
    }
    Ok((all, !whole))
}

fn listed(line: &str) -> Option<Listed> {
    let mut parts = line.splitn(6, '|');
    let mut next = || parts.next();
    let (size, seconds, time, inode, changed) = (next()?, next()?, next()?, next()?, next()?);
    let rel = next()?.strip_prefix("./")?;
    let bytes: u64 = size.parse().ok()?;
    let since: u64 = seconds.parse().ok()?;
    // `2026-12-28 10:00:00.123456789 +0000`
    let fraction = time.split_once('.').and_then(|(_, f)| f.get(..9));
    let nanos: u32 = fraction.and_then(|f| f.parse().ok()).unwrap_or(0);
    let modified = SystemTime::UNIX_EPOCH.checked_add(Duration::new(since, nanos))?;
    plain(rel).then(|| Listed {
        rel: rel.to_string(),
        size: bytes,
        modified,
        stamp: format!("{size}|{time}|{inode}|{changed}"),
    })
}

/// How much [`Copy::update`] brings.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Extent {
    /// Everything, within the limits.
    All,
    /// The files written last, enough to go on with the latest conversation.
    Newest,
}

/// How many files are the newest.
const NEWEST: usize = 40;

/// A copy of the conversations of one sandbox.
#[derive(Debug)]
pub struct Copy {
    dir: tempfile::TempDir,
    /// What each file was when it was copied, by its path from `state/`.
    files: HashMap<PathBuf, Stamp>,
}

impl Copy {
    /// An empty one, for an agent that works in `cwd`.
    pub fn new(cwd: &str) -> std::io::Result<Self> {
        // (Its folder is the user's alone.)
        let dir = tempfile::Builder::new().prefix("nanosb-talks-").tempdir()?;
        std::fs::create_dir(dir.path().join("state"))?;
        let config = serde_json::json!({ "workdir": cwd });
        std::fs::write(dir.path().join("config.json"), config.to_string())?;
        Ok(Self {
            dir,
            files: HashMap::new(),
        })
    }

    /// Laid out as the folder of a sandbox: its `state/` has the stores, and its
    /// `config.json` the working folder.
    pub fn dir(&self) -> &Path {
        self.dir.path()
    }

    /// Bring what changed in `stores`. Whether more is left for the next time.
    pub fn update(
        &mut self,
        guest: &dyn Guest,
        stores: &[Store],
        extent: Extent,
    ) -> Result<bool, String> {
        let (mut all, mut cut) = list(guest, stores)?;
        let mut more = false;
        // The agent may write to a database meanwhile. Its two files belong together, so
        // they are copied again until both are as they were listed.
        for again in 0..3 {
            more = self.bring(guest, stores, &all, cut, extent)?;
            if again == 2 || !stores.iter().any(|s| is_database(s.files)) {
                break;
            }
            let now = list(guest, stores)?;
            if now.0 == all {
                break;
            }
            (all, cut) = now;
        }
        Ok(more)
    }

    fn bring(
        &mut self,
        guest: &dyn Guest,
        stores: &[Store],
        all: &[Vec<Listed>],
        cut: bool,
        extent: Extent,
    ) -> Result<bool, String> {
        let mut found: Vec<(&Store, &Listed)> = stores
            .iter()
            .zip(all)
            .flat_map(|(store, files)| files.iter().map(move |f| (store, f)))
            .collect();
        found.sort_by_key(|(_, f)| std::cmp::Reverse(f.modified));
        let there: Vec<PathBuf> = found.iter().map(|(s, f)| s.state.join(&f.rel)).collect();
        if !cut {
            let gone = |path: &PathBuf| !there.contains(path);
            for path in self
                .files
                .keys()
                .filter(|p| gone(p))
                .cloned()
                .collect::<Vec<_>>()
            {
                self.forget(&path).map_err(|e| e.to_string())?;
            }
        }
        // Names and titles of conversations: few and small, and needed for the others.
        let small = |(store, file): &(&Store, &Listed)| {
            store.files == Files::CodexIndex || file.rel.ends_with("/.project_root")
        };
        found.sort_by_key(|f| !small(f));
        found.truncate(match extent {
            Extent::All => MAX_FILES,
            Extent::Newest => NEWEST,
        });
        let (mut kept, mut read, mut more) = (0, 0, false);
        for (store, file) in found {
            // The one that has all conversations, or none can be listed.
            let only = matches!(store.files, Files::Database(_));
            let most = match is_database(store.files) {
                true if file.size > MAX_DATABASE => {
                    let why = format!(
                        "{} has {} MB, and at most {} are read",
                        file.rel,
                        file.size >> 20,
                        MAX_DATABASE >> 20
                    );
                    if only {
                        return Err(why);
                    }
                    eprintln!("nanosb: a conversation is not read: {why}");
                    continue;
                }
                true => file.size,
                false => file.size.min(MAX_FILE + 1),
            };
            kept += most;
            if kept > MAX_COPY {
                break;
            }
            let path = store.state.join(&file.rel);
            if self.files.get(&path) == Some(&file.stamp) {
                continue;
            }
            if read >= MAX_UPDATE {
                more = true;
                break;
            }
            read += most;
            let from = format!("{GUEST_HOME}/{}/{}", store.guest, file.rel);
            // One that went, or cannot be read, is no reason to lose the others.
            match read_file(guest, &from, most) {
                Ok(bytes) => self.put(&path, &bytes, file).map_err(|e| e.to_string())?,
                Err(why) if only => return Err(why),
                Err(why) => eprintln!("nanosb: a conversation is not read: {from}: {why}"),
            }
        }
        Ok(more)
    }

    fn put(&mut self, path: &Path, bytes: &[u8], file: &Listed) -> std::io::Result<()> {
        let to = self.dir().join("state").join(path);
        if let Some(parent) = to.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(&to, bytes)?;
        std::fs::File::options()
            .write(true)
            .open(&to)?
            .set_modified(file.modified)?;
        self.files.insert(path.into(), file.stamp.clone());
        Ok(())
    }

    fn forget(&mut self, path: &Path) -> std::io::Result<()> {
        self.files.remove(path);
        match std::fs::remove_file(self.dir().join("state").join(path)) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
            _ => Ok(()),
        }
    }

    /// Delete the file at `path` (from `state/`), one that was copied, in the sandbox and
    /// here.
    pub fn remove(
        &mut self,
        guest: &dyn Guest,
        stores: &[Store],
        path: &Path,
    ) -> Result<(), String> {
        let copied = self.files.contains_key(path);
        let from = stores.iter().filter(|_| copied).find_map(|store| {
            let rel = path.strip_prefix(&store.state).ok()?;
            let rel = rel.to_string_lossy().replace('\\', "/");
            Some(format!("{GUEST_HOME}/{}/{rel}", store.guest))
        });
        guest.remove(&from.ok_or("it is no conversation of this sandbox")?)?;
        self.forget(path).map_err(|e| e.to_string())
    }
}

/// Whether a store is a database, which is copied as a whole.
fn is_database(files: Files) -> bool {
    matches!(files, Files::Database(_) | Files::CursorChats)
}

/// `size` bytes of the file `path`, or fewer when it has got shorter.
fn read_file(guest: &dyn Guest, path: &str, size: u64) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    while (out.len() as u64) < size {
        let want = PART.min(size - out.len() as u64);
        let part = guest.read(path, out.len() as u64, want)?;
        if part.len() as u64 > want {
            return Err("the sandbox sent more than was asked for".into());
        }
        let ended = (part.len() as u64) < want;
        out.extend(part);
        if ended {
            break;
        }
    }
    Ok(out)
}

/// What the running `guest` has in `stores`, to tell later whether it changed.
pub fn changes(guest: &dyn Guest, stores: &[Store]) -> Result<String, String> {
    use sha2::Digest;
    let (all, _) = list(guest, stores)?;
    let mut lines: Vec<String> = all
        .iter()
        .flatten()
        .map(|f| format!("{}|{}", f.rel, f.stamp))
        .collect();
    lines.sort_unstable();
    let digest = sha2::Sha256::digest(lines.join("\n").as_bytes());
    Ok(digest.iter().map(|b| format!("{b:02x}")).collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    const CWD: &str = "/home/developer/shop";

    /// A sandbox whose answers the test writes.
    #[derive(Default)]
    struct Sandbox {
        /// The answers to the next lists; the last one stays.
        lists: RefCell<Vec<String>>,
        files: RefCell<HashMap<String, Vec<u8>>>,
        read: RefCell<Vec<String>>,
        /// Bytes it sends beyond what was asked for.
        too_many: usize,
    }

    impl Guest for Sandbox {
        fn run(&self, _: &str, _: usize) -> Result<String, String> {
            let mut lists = self.lists.borrow_mut();
            Ok(match lists.len() {
                1 => lists[0].clone(),
                _ => lists.remove(0),
            })
        }

        fn read(&self, path: &str, offset: u64, len: u64) -> Result<Vec<u8>, String> {
            self.read.borrow_mut().push(path.into());
            let files = self.files.borrow();
            let all = files.get(path).ok_or("no such file")?;
            let from = all.len().min(offset as usize);
            let to = all.len().min(from + len as usize + self.too_many);
            Ok(all[from..to].to_vec())
        }

        fn remove(&self, path: &str) -> Result<(), String> {
            let gone = self.files.borrow_mut().remove(path);
            gone.map(drop).ok_or("no such file".into())
        }
    }

    impl Sandbox {
        fn says(&self, lists: &[&str]) {
            *self.lists.borrow_mut() = lists.iter().map(|l| l.to_string()).collect();
        }

        fn has(&self, path: &str, bytes: &[u8]) {
            let path = format!("{GUEST_HOME}/{path}");
            self.files.borrow_mut().insert(path, bytes.into());
        }

        fn reads(&self) -> Vec<String> {
            self.read.take()
        }
    }

    fn line(name: &str, size: usize, seconds: u64) -> String {
        format!("{size}|{seconds}|2026-12-28 10:00:00.500000000 +0000|7|{seconds}|./{name}\n")
    }

    fn claude() -> (Vec<Store>, String) {
        let stores = stores(AgentType::Claude, CWD);
        let at = stores[0].guest.clone();
        assert_eq!(at, ".claude/projects/-home-developer-shop");
        (stores, at)
    }

    #[test]
    fn what_changed_is_copied_and_nothing_else() {
        let (stores, at) = claude();
        let guest = Sandbox::default();
        guest.has(&format!("{at}/a.jsonl"), b"one");
        guest.has(&format!("{at}/b.jsonl"), b"three");
        let list = |lines: &[String]| format!("STORE\n{}END\n", lines.concat());
        let (a, b) = (line("a.jsonl", 3, 100), line("b.jsonl", 5, 200));
        guest.says(&[&list(&[a.clone(), b, line("agent-x.jsonl", 1, 1)])]);
        let mut copy = Copy::new(CWD).unwrap();
        assert_eq!(workdir(copy.dir()), CWD);
        assert_eq!(copy.update(&guest, &stores, Extent::All), Ok(false));
        let here = copy.dir().join("state").join(&at);
        assert_eq!(std::fs::read(here.join("a.jsonl")).unwrap(), b"one");
        let time = std::fs::metadata(here.join("a.jsonl")).unwrap().modified();
        let want = SystemTime::UNIX_EPOCH + Duration::from_millis(100_500);
        assert_eq!(time.unwrap(), want);
        // The newest first, and no sub-agent's.
        let full = |name: &str| format!("{GUEST_HOME}/{at}/{name}");
        assert_eq!(guest.reads(), [full("b.jsonl"), full("a.jsonl")]);

        // The same list again: nothing is read. Then one changed, and one is gone.
        copy.update(&guest, &stores, Extent::All).unwrap();
        assert!(guest.reads().is_empty());
        guest.has(&format!("{at}/a.jsonl"), b"one more");
        guest.says(&[&list(&[line("a.jsonl", 8, 300)])]);
        copy.update(&guest, &stores, Extent::All).unwrap();
        assert_eq!(guest.reads(), [full("a.jsonl")]);
        assert_eq!(std::fs::read(here.join("a.jsonl")).unwrap(), b"one more");
        assert!(!here.join("b.jsonl").exists());

        // Deleted in both places, and only what was copied.
        let of = |name: &str| stores[0].state.join(name);
        for other in [of("b.jsonl"), of("../../.credentials.json")] {
            assert!(copy.remove(&guest, &stores, &other).is_err());
        }
        copy.remove(&guest, &stores, &of("a.jsonl")).unwrap();
        assert!(!here.join("a.jsonl").exists());
        assert!(!guest.files.borrow().contains_key(&full("a.jsonl")));
    }

    /// Whatever the sandbox says, nothing is written outside the copy.
    #[test]
    fn names_that_lead_elsewhere_are_left_out() {
        for bad in [
            "../a.jsonl",
            "x/../../a.jsonl",
            "/etc/a.jsonl",
            "..",
            "",
            "a\\b.jsonl",
            "c:a.jsonl",
            "a b.jsonl",
            "a\u{202e}.jsonl",
            "x//a.jsonl",
            "a.jsonl.",
            &format!("{}.jsonl", "a".repeat(300)),
        ] {
            assert!(!plain(bad), "{bad:?}");
            assert_eq!(listed(line(bad, 1, 1).trim_end()), None, "{bad:?}");
        }
        assert!(plain("2026/12/28/rollout-2026-12-28T10-00-00-0199.jsonl"));
        for bad in [
            "",
            "x",
            "1|2",
            "-1|1|t|1|1|./a",
            "1|99999999999999999999|t|1|1|./a",
        ] {
            assert_eq!(listed(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn a_damaged_answer_is_refused() {
        let (stores, _) = claude();
        let a = line("a.jsonl", 1, 1);
        for (bad, why) in [
            (String::new(), "did not finish"),
            (format!("STORE\n{a}"), "did not finish"),
            ("STORE\nLINK\nEND\n".into(), "through a link"),
            ("STORE\nSTORE\nEND\n".into(), "damaged"),
            ("END\n".into(), "damaged"),
        ] {
            let e = parse(&bad, &stores).unwrap_err();
            assert!(e.contains(why), "{bad:?}: {e}");
        }
        // One that was cut keeps its whole lines.
        let long = format!("STORE\n{}{}", a.repeat(MAX_LIST / a.len() + 1), "12|3");
        let (files, cut) = parse(&long, &stores).unwrap();
        assert!(cut && files[0].len() == MAX_LIST / a.len() + 1);
    }

    #[test]
    fn a_sandbox_cannot_send_more_than_is_asked_for() {
        let (stores, at) = claude();
        let guest = Sandbox {
            too_many: 1,
            ..Default::default()
        };
        guest.has(&format!("{at}/a.jsonl"), &[b'x'; 100]);
        guest.says(&[&format!("STORE\n{}END\n", line("a.jsonl", 10, 1))]);
        let mut copy = Copy::new(CWD).unwrap();
        copy.update(&guest, &stores, Extent::All).unwrap();
        let file = copy.dir().join("state").join(&at).join("a.jsonl");
        assert!(!file.exists());

        // Of a huge file its beginning, with the byte that shows that there is more.
        let guest = Sandbox::default();
        let size = MAX_FILE as usize + 100;
        guest.has(&format!("{at}/a.jsonl"), &vec![b'x'; size]);
        guest.says(&[&format!("STORE\n{}END\n", line("a.jsonl", size, 1))]);
        copy.update(&guest, &stores, Extent::All).unwrap();
        assert_eq!(std::fs::metadata(&file).unwrap().len(), MAX_FILE + 1);
    }

    /// Only so many files, and each update goes on where the last one stopped.
    #[test]
    fn a_large_store_comes_in_parts() {
        let (stores, at) = claude();
        let guest = Sandbox::default();
        let size = MAX_FILE as usize;
        let mut list = String::from("STORE\n");
        for n in 0..10 {
            guest.has(&format!("{at}/{n}.jsonl"), &vec![b'x'; size]);
            list += &line(&format!("{n}.jsonl"), size, n);
        }
        guest.says(&[&(list + "END\n")]);
        let mut copy = Copy::new(CWD).unwrap();
        assert_eq!(copy.update(&guest, &stores, Extent::All), Ok(true));
        assert_eq!(copy.files.len(), 8);
        assert_eq!(copy.update(&guest, &stores, Extent::All), Ok(false));
        assert_eq!(copy.files.len(), 10);

        let many: String = (0..500)
            .map(|n| line(&format!("n{n}.jsonl"), 1, n))
            .collect();
        (0..500).for_each(|n| guest.has(&format!("{at}/n{n}.jsonl"), b"x"));
        guest.says(&[&format!("STORE\n{many}END\n")]);
        copy.update(&guest, &stores, Extent::Newest).unwrap();
        assert_eq!(copy.files.len(), NEWEST);
        copy.update(&guest, &stores, Extent::All).unwrap();
        assert_eq!(copy.files.len(), MAX_FILES);
    }

    /// The two files of a database are of one moment, as far as the sandbox lets us.
    #[test]
    fn a_database_that_is_written_to_is_copied_again() {
        let stores = stores(AgentType::Goose, CWD);
        assert_eq!(stores[0].state, Path::new(".local_share_goose/sessions"));
        let at = ".local/share/goose/sessions";
        let guest = Sandbox::default();
        guest.has(&format!("{at}/sessions.db"), b"db");
        guest.has(&format!("{at}/sessions.db-wal"), b"wal");
        let list = |db: u64| {
            let (db, wal) = (line("sessions.db", 2, db), line("sessions.db-wal", 3, 9));
            format!("STORE\n{db}{wal}{}END\n", line("sessions.db-shm", 3, 9))
        };
        guest.says(&[&list(1), &list(2), &list(2)]);
        let mut copy = Copy::new(CWD).unwrap();
        copy.update(&guest, &stores, Extent::All).unwrap();
        let reads = guest.reads();
        let of_db = reads.iter().filter(|p| p.ends_with("sessions.db"));
        assert_eq!((of_db.count(), reads.len()), (2, 3));

        let large = line("sessions.db", MAX_DATABASE as usize + 1, 5);
        guest.says(&[&format!("STORE\n{large}END\n")]);
        let e = copy.update(&guest, &stores, Extent::All).unwrap_err();
        assert!(e.contains("sessions.db has 64 MB"), "{e}");
    }

    /// The readers look where the home volume has them.
    #[test]
    fn the_stores_are_among_the_conversations_of_the_table() {
        for agent in AgentType::ALL {
            let folders = sandbox::deploy::home_conversations(*agent);
            let stores = stores(*agent, CWD);
            let Some(first) = folders.first() else {
                continue;
            };
            assert!(
                Path::new(&stores[0].guest).starts_with(first),
                "{agent}: {stores:?}"
            );
            let out = script(&stores);
            assert!(out.contains(&format!("s '{GUEST_HOME}/{first}")), "{out}");
        }
        assert!(stores(AgentType::Crush, CWD).is_empty());
    }
}
