//! The files of a sandbox with no project (sketch 3l): what is new or changed
//! in the workload user's home since the sandbox was created, asked from the
//! running guest as that user.
//!
//! One shell script, POSIX `sh` with `find`, `xargs`, `od`, `stat` and
//! `grep`, which every agent image has (GNU or BusyBox; BSD `stat` too, for
//! the tests): it walks the home
//! once (hidden names, [`SKIP_DIRS`] and other file systems left out, links
//! never followed), keeps the regular files changed since the sandbox was
//! created, and prints their names as hex, so any byte of a name comes back
//! as it was, then their sizes and, for those up to 1 MiB, their line counts.
//! The walk stops after [`MAX_NAMES`] names' worth of output or
//! [`WALK_SECS`]; the list then says it is partial. Everything the guest
//! answers is checked here: a name that leaves the home, is not UTF-8, has
//! an empty part or a hidden one is left out (and counted).

use std::collections::{BTreeMap, HashMap};

use std::sync::{LazyLock, Mutex};
use std::time::{Duration, SystemTime};

use nanosb_client::SandboxClient;
use nanosb_protocol::ExecRequest;

use crate::commands::workspace::ChangedFile;
use crate::error::{ApiError, ApiErrorCode};
use crate::file_view::{self, FileView};
use crate::folder_changes::SKIP_DIRS;
use crate::repos::{RepoChanges, RepoKind, OTHER_FILES, OTHER_NAME};

/// The most files listed.
pub const MAX_FILES: usize = 5_000;
/// About this many names are walked (the walk's output is cut at
/// [`WALK_BYTES`]).
pub const MAX_NAMES: usize = 20_000;
/// The walk's output, at most (names of about 100 bytes).
pub const WALK_BYTES: usize = MAX_NAMES * 100;
/// The walk stops after this long.
pub const WALK_SECS: u64 = 10;
/// Files up to this size get a line count.
pub const COUNT_MAX: u64 = 1 << 20;
/// What a stopped or paused sandbox says.
pub const NOT_RUNNING: &str = "Start the sandbox to see its files.";
/// The line under each group.
pub const ONLY_HERE: &str = "These files are only in this sandbox, not on your computer.";

/// What the guest answered, checked.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Listing {
    /// The workload user's home in the guest.
    pub home: String,
    /// Paths relative to the home, with their size and line count.
    pub files: Vec<Found>,
    /// The walk stopped early, or more than [`MAX_FILES`] changed.
    pub partial: bool,
    /// Names that were left out (not UTF-8, leaving the home).
    pub refused: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Found {
    pub path: String,
    pub size: Option<u64>,
    /// Seconds since 1970 of its last change, as the guest says.
    pub mtime: Option<u64>,
    pub lines: Option<u32>,
}

/// The script that lists the files changed in the last `minutes` minutes.
pub fn script(minutes: u64) -> String {
    let skip: String = SKIP_DIRS
        .iter()
        .map(|d| format!(" -o -name '{d}'"))
        .collect();
    format!(
        r#"cd "$HOME" 2>/dev/null || {{ echo NOHOME; exit 0; }}
d=$(mktemp -d 2>/dev/null) || {{ echo NOTMP; exit 0; }}
trap 'rm -rf "$d"' EXIT
t=""; command -v timeout >/dev/null 2>&1 && t="timeout {secs}"
printf 'HOME '; printf '%s' "$HOME" | od -An -v -tx1 | tr -d ' \n'; echo
{{ $t find . -xdev \( ! -path . \( -name '.*'{skip} \) \) -prune -o -print0 2>/dev/null; echo $? > "$d/rc"; }} | head -c {bytes} > "$d/all"
echo "WALK $(cat "$d/rc" 2>/dev/null || echo 1) $(wc -c < "$d/all")"
xargs -0 -r sh -c 'find "$@" -prune -type f -mmin -{minutes} -print0' sh < "$d/all" 2>/dev/null > "$d/new"
xargs -0 -r sh -c 'find "$@" -prune -size -{kib}k -print0' sh < "$d/new" 2>/dev/null > "$d/small"
printf 'NEW '; od -An -v -tx1 < "$d/new" | tr -d ' \n'; echo
s="stat -c %s.%Y"; stat -c %s . >/dev/null 2>&1 || s="stat -f %z.%m"
echo SIZES; xargs -0 -r $s -- < "$d/new" 2>/dev/null
printf 'SMALL '; od -An -v -tx1 < "$d/small" | tr -d ' \n'; echo
echo LINES; LC_ALL=C xargs -0 -r grep -c -h '' -- < "$d/small" 2>/dev/null
echo END
"#,
        secs = WALK_SECS,
        bytes = WALK_BYTES,
        kib = COUNT_MAX / 1024 + 1,
    )
}

fn unhex(text: &str) -> Option<Vec<u8>> {
    let text = text.trim();
    if !text.len().is_multiple_of(2) {
        return None;
    }
    (0..text.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(text.get(i..i + 2)?, 16).ok())
        .collect()
}

/// `./a/b` as `a/b`, or `None` for a name that is not a plain path in the home.
fn relative(raw: &[u8]) -> Option<String> {
    let text = std::str::from_utf8(raw).ok()?;
    let rest = text.strip_prefix("./")?;
    // A hidden part (`.git`, `.config` …) is never listed, whatever the guest
    // says: it is not saved either.
    let ok = !rest.is_empty()
        && rest
            .split('/')
            .all(|c| !c.is_empty() && !c.starts_with('.') && !c.contains('\0'));
    ok.then(|| rest.to_string())
}

/// The names of a NUL-separated hex list; a last name without its NUL was cut.
fn names(hex: &str) -> Option<Vec<Vec<u8>>> {
    let bytes = unhex(hex)?;
    let mut out: Vec<Vec<u8>> = bytes.split(|b| *b == 0).map(<[u8]>::to_vec).collect();
    // After the last NUL: empty, or a name that was cut.
    out.pop();
    Some(out)
}

/// The most of a guest's answer that is read.
pub const MAX_ANSWER: usize = 8 << 20;

/// What `ask` prints, at most `max` bytes. `ask` gets a sink for its output
/// that answers `false` past the limit: it then stops reading, and the
/// stream is closed.
pub fn capped<A>(ask: A, max: usize) -> Result<String, String>
where
    A: FnOnce(&mut dyn FnMut(&str) -> bool) -> Result<(), String>,
{
    let mut out = String::new();
    let mut over = false;
    let done = ask(&mut |data: &str| {
        if out.len() + data.len() > max {
            over = true;
            return false;
        }
        out.push_str(data);
        true
    });
    match (done, over) {
        (_, true) => Err(format!(
            "The sandbox's answer is larger than {} MB.",
            max >> 20
        )),
        (Err(e), _) => Err(e),
        (Ok(()), false) => Ok(out),
    }
}

/// Run `script` in `sandbox` as its workload user; its stdout, [`capped`],
/// within `deadline`. Past either the connection is closed, which ends the
/// guest's process: nothing goes on in the background.
fn run(
    client: &SandboxClient,
    sandbox: &str,
    script: String,
    deadline: Duration,
) -> Result<String, String> {
    run_with(client, sandbox, script, "", deadline).map(|(out, _)| out)
}

/// [`run`] with `input` on the script's stdin; also its exit code, when it
/// ended by itself.
fn run_with(
    client: &SandboxClient,
    sandbox: &str,
    script: String,
    input: &str,
    deadline: Duration,
) -> Result<(String, Option<i32>), String> {
    let mut req = ExecRequest::new(script);
    req.name = Some(sandbox.to_string());
    req.shell = true;
    req.workload_user = true;
    req.timeout_secs = Some(deadline.as_secs() + 1);
    let sb = client.sandbox(sandbox.to_string());
    let until = std::time::Instant::now() + deadline;
    let mut code = None;
    let out = capped(
        |sink| {
            sb.exec_stream_with_input_until(req, input, until, |ev| match ev {
                nanosb_protocol::GuestEvent::Stdout { data } => sink(&data),
                _ => true,
            })
            .map(|c| code = c)
            .map_err(|e| match e {
                nanosb_client::Error::Timeout(_) => {
                    "The sandbox didn't answer in time.".to_string()
                }
                e => e.to_string(),
            })
        },
        MAX_ANSWER,
    )?;
    Ok((out, code))
}

/// The sandboxes being asked for their files now: one listing at a time.
static LISTING: LazyLock<Mutex<std::collections::HashSet<String>>> =
    LazyLock::new(Default::default);

struct Listing1<'a>(&'a str);

impl Drop for Listing1<'_> {
    fn drop(&mut self) {
        LISTING
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(self.0);
    }
}

/// `sandbox` is being listed, unless it is already.
fn one_listing(sandbox: &str) -> Option<Listing1<'_>> {
    let new = LISTING
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(sandbox.to_string());
    // (The guard is made after the lock is let go: its drop takes it.)
    new.then(|| Listing1(sandbox))
}

/// The guest's answer to [`script`].
pub fn parse(out: &str) -> Result<Listing, String> {
    if out.trim_start().starts_with("NOHOME") {
        return Err("The sandbox's home folder can't be read.".into());
    }
    let mut home = None;
    let mut walk_cut = false;
    let mut new = None;
    let mut small = None;
    let mut sizes = Vec::new();
    let mut lines = Vec::new();
    let mut section = "";
    for line in out.lines() {
        let (word, rest) = line.split_once(' ').unwrap_or((line, ""));
        match word {
            "HOME" => home = unhex(rest).and_then(|b| String::from_utf8(b).ok()),
            "WALK" => {
                let mut it = rest.split(' ');
                let status: i32 = it.next().and_then(|s| s.parse().ok()).unwrap_or(0);
                let size: usize = it.next().and_then(|s| s.trim().parse().ok()).unwrap_or(0);
                walk_cut = status != 0 || size >= WALK_BYTES;
            }
            "NEW" => new = Some(names(rest).ok_or("the list of files is damaged")?),
            "SMALL" => small = Some(names(rest).ok_or("the list of files is damaged")?),
            "SIZES" | "LINES" | "END" => section = word,
            n if section == "SIZES" => sizes.push(
                n.trim()
                    .split_once('.')
                    .and_then(|(s, m)| Some((s.parse::<u64>().ok()?, m.parse::<u64>().ok()?))),
            ),
            n if section == "LINES" => lines.push(n.trim().parse::<u32>().ok()),
            _ => {}
        }
    }
    if section != "END" {
        return Err("The sandbox did not finish its answer.".into());
    }
    let home = home
        .filter(|h| h.starts_with('/'))
        .ok_or("no home folder")?;
    let new = new.ok_or("no list of files")?;
    let small = small.unwrap_or_default();
    // Numbers line up with names only when one came for each.
    let sizes = (sizes.len() == new.len()).then_some(sizes);
    let counts: HashMap<&[u8], Option<u32>> = match lines.len() == small.len() {
        true => small.iter().map(Vec::as_slice).zip(lines).collect(),
        false => HashMap::new(),
    };
    let mut listing = Listing {
        home,
        partial: walk_cut,
        ..Listing::default()
    };
    for (n, raw) in new.iter().enumerate() {
        let Some(path) = relative(raw) else {
            listing.refused += 1;
            continue;
        };
        if listing.files.len() == MAX_FILES {
            listing.partial = true;
            break;
        }
        listing.files.push(Found {
            path,
            size: sizes.as_ref().and_then(|s| s[n]).map(|(size, _)| size),
            mtime: sizes.as_ref().and_then(|s| s[n]).map(|(_, m)| m),
            lines: counts.get(raw.as_slice()).copied().flatten(),
        });
    }
    listing.files.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(listing)
}

/// One group per top folder, then the files directly in the home.
pub fn groups(listing: &Listing) -> Vec<RepoChanges> {
    let mut by: BTreeMap<String, Vec<ChangedFile>> = BTreeMap::new();
    for f in &listing.files {
        let top = match f.path.split_once('/') {
            Some((top, _)) => top.to_string(),
            None => OTHER_FILES.to_string(),
        };
        by.entry(top).or_default().push(ChangedFile {
            status: "A".into(),
            path: f.path.clone(),
            added: f.lines,
            removed: f.lines.map(|_| 0),
            changed_ms: f.mtime.map(|s| s.saturating_mul(1000)),
        });
    }
    let loose = by.remove(OTHER_FILES);
    let mut out: Vec<RepoChanges> = by
        .into_iter()
        .map(|(top, files)| guest_group(&top, &top, files))
        .collect();
    if let Some(files) = loose {
        out.push(guest_group(OTHER_FILES, OTHER_NAME, files));
    }
    if listing.partial {
        for g in &mut out {
            g.truncated = true;
        }
    }
    out
}

fn guest_group(repo: &str, name: &str, files: Vec<ChangedFile>) -> RepoChanges {
    let mut g = RepoChanges::empty(RepoKind::Guest, repo, name);
    g.list(files);
    g
}

/// The one group of a sandbox whose files can't be asked for: why.
pub fn unasked(why: &str) -> Vec<RepoChanges> {
    let mut g = RepoChanges::empty(RepoKind::Guest, "", "Files");
    g.error = Some(why.to_string());
    vec![g]
}

/// The one group of a sandbox with nothing new yet.
pub fn unasked_empty() -> Vec<RepoChanges> {
    vec![RepoChanges::empty(RepoKind::Guest, "", "Files")]
}

/// The last listing of each sandbox: a file is read only when it is in it.
static LAST: LazyLock<Mutex<HashMap<String, Listing>>> = LazyLock::new(Default::default);

/// Minutes since the sandbox was created, with two to spare for the
/// guest's clock: from its `config.json`, written at create.
fn minutes_since_created(sandbox: &str) -> u64 {
    let made = std::fs::metadata(nanosb_client::sandbox_dir(sandbox).join("config.json"))
        .and_then(|m| m.modified())
        .unwrap_or(SystemTime::UNIX_EPOCH);
    let age = SystemTime::now()
        .duration_since(made)
        .unwrap_or(Duration::ZERO);
    age.as_secs().div_ceil(60) + 2
}

/// Ask the running `sandbox` for its files.
pub fn list(client: &SandboxClient, sandbox: &str) -> Result<Listing, ApiError> {
    let Some(_one) = one_listing(sandbox) else {
        // One is under way (a poll, say): its answer is this one's too.
        return answer_of_the_running_one(sandbox);
    };
    let script = script(minutes_since_created(sandbox));
    let out = run(client, sandbox, script, Duration::from_secs(WALK_SECS + 10)).map_err(|e| {
        ApiError::new(
            ApiErrorCode::Conflict,
            format!("The sandbox didn't list its files: {e}"),
        )
    })?;
    let listing = parse(&out).map_err(|why| ApiError::new(ApiErrorCode::Conflict, why))?;
    LAST.lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(sandbox.to_string(), listing.clone());
    Ok(listing)
}

/// Wait for the listing of `sandbox` that runs now, at most as long as one
/// may take, and answer what it found.
fn answer_of_the_running_one(sandbox: &str) -> Result<Listing, ApiError> {
    let until = std::time::Instant::now() + Duration::from_secs(WALK_SECS + 12);
    while LISTING
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .contains(sandbox)
    {
        if std::time::Instant::now() > until {
            return Err(ApiError::new(
                ApiErrorCode::Conflict,
                "The sandbox didn't list its files in time.",
            ));
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    LAST.lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(sandbox)
        .cloned()
        .ok_or_else(|| ApiError::new(ApiErrorCode::Conflict, "The sandbox didn't list its files."))
}

/// The full guest path of a listed `path` of `sandbox`, or why not.
pub fn listed(sandbox: &str, path: &str) -> Result<(String, Found), ApiError> {
    let all = LAST.lock().unwrap_or_else(|e| e.into_inner());
    let listing = all.get(sandbox);
    let found = listing
        .and_then(|l| l.files.iter().find(|f| f.path == path))
        .ok_or_else(|| {
            ApiError::new(
                ApiErrorCode::NotFound,
                format!("{path} is not among the sandbox's files"),
            )
        })?;
    let home = listing.map(|l| l.home.trim_end_matches('/')).unwrap_or("");
    Ok((format!("{home}/{path}"), found.clone()))
}

/// A listed file of `sandbox` for the file view: all of it added, read from
/// the guest (a link is not read).
pub fn file_view(client: &SandboxClient, sandbox: &str, path: &str) -> Result<FileView, ApiError> {
    let (full, found) = listed(sandbox, path)?;
    let sb = client.sandbox(sandbox.to_string());
    let stat = sb.fs_stat(&full)?;
    let file = ChangedFile {
        status: "A".into(),
        path: path.to_string(),
        added: found.lines,
        removed: found.lines.map(|_| 0),
        changed_ms: found.mtime.map(|s| s.saturating_mul(1000)),
    };
    if stat.is_dir || stat.is_symlink {
        return Ok(FileView::of(
            &file,
            file_view::FileContent::Nothing {
                why: "It is no longer a file.".into(),
            },
        ));
    }
    let bytes = match stat.size <= file_view::MAX_READ {
        true => {
            // Exactly its size: an older guest agent answers nothing past the end.
            let mut data = sb.fs_read_range(&full, 0, stat.size)?;
            if data.len() as u64 != stat.size {
                return Ok(FileView::of(
                    &file,
                    file_view::FileContent::Nothing {
                        why: "The sandbox did not send it whole. Restart the sandbox to see it."
                            .into(),
                    },
                ));
            }
            data.truncate(usize::try_from(file_view::MAX_READ).unwrap_or(usize::MAX));
            Some(data)
        }
        false => None,
    };
    Ok(FileView::of(
        &file,
        file_view::bytes_as('+', stat.size, bytes),
    ))
}

/// Why `sandbox`'s files can't be edited now ([`crate::edit_file::guest_edit_off`]):
/// `None` while it runs; on hold for a snapshot or not known, as not running.
pub fn edit_off(client: &SandboxClient, sandbox: &str) -> Option<&'static str> {
    let (running, paused) = client.get(sandbox).map_or((false, false), |i| {
        (
            i.state == nanosb_protocol::SandboxState::Running && !i.held,
            i.paused,
        )
    });
    crate::edit_file::guest_edit_off(running, paused)
}

/// A listed file of `sandbox`, whole: its size and its bytes (`None`: larger
/// than `max`). A link or a folder is not read.
pub fn read_whole(
    client: &SandboxClient,
    sandbox: &str,
    path: &str,
    max: u64,
) -> Result<(u64, Option<Vec<u8>>), ApiError> {
    let (full, _) = listed(sandbox, path)?;
    let sb = client.sandbox(sandbox.to_string());
    let stat = sb.fs_stat(&full)?;
    if stat.is_dir || stat.is_symlink {
        return Err(ApiError::new(
            ApiErrorCode::NotFound,
            format!("{path} is no longer a file."),
        ));
    }
    if stat.size > max {
        return Ok((stat.size, None));
    }
    // Exactly its size (as Save to a folder reads it): an older guest agent
    // answers nothing past the end.
    let data = sb.fs_read_range(&full, 0, stat.size)?;
    if data.len() as u64 != stat.size {
        return Err(ApiError::new(
            ApiErrorCode::Conflict,
            "The sandbox did not send it whole. Restart the sandbox to open it.",
        ));
    }
    Ok((stat.size, Some(data)))
}

/// The exit code of [`write_script`] for a file that changed since it was
/// opened; 4: it is no longer a regular file (a link, a folder).
pub const SAVE_CHANGED: i32 = 3;
pub const SAVE_NOT_A_FILE: i32 = 4;

/// `text` quoted for `sh`.
fn quoted(text: &str) -> String {
    format!("'{}'", text.replace('\'', r#"'\''"#))
}

/// The script that saves `text`, read from its stdin, as the guest file
/// `full` (an absolute path): into a temp file beside it, checked against
/// `text`'s sha256, then, when `full` still has the sha256 `expect` (`""`:
/// not there; `None`: whatever it holds), renamed over it with its mode.
/// Else it prints `changed` and ends with [`SAVE_CHANGED`]; nothing is
/// replaced and the temp file goes. A link is never written through. POSIX
/// `sh` with `head -c`, `mktemp`, `sha256sum` (or `shasum -a 256`), `stat`.
pub fn write_script(full: &str, text: &str, expect: Option<&str>) -> String {
    let new = crate::skill_store::sha256_hex(text.as_bytes());
    let check = match expect {
        Some(expect) => format!(
            r#"c=""; [ -f "$t" ] && c=$(h "$t")
[ "$c" = {e} ] || {{ echo changed; exit {SAVE_CHANGED}; }}
"#,
            e = quoted(expect)
        ),
        None => String::new(),
    };
    format!(
        r#"t={t}
h() {{ if command -v sha256sum >/dev/null 2>&1; then sha256sum; else shasum -a 256; fi < "$1" | cut -d ' ' -f 1; }}
if [ -L "$t" ] || {{ [ -e "$t" ] && [ ! -f "$t" ]; }}; then echo notfile; exit {SAVE_NOT_A_FILE}; fi
find "${{t%/*}}" -maxdepth 1 -name '{prefix}*' -type f -mmin +1 -exec rm -f {{}} \; 2>/dev/null
n=$(mktemp "${{t%/*}}/{prefix}XXXXXXXXXXXXXXXX") || {{ echo notmp; exit 5; }}
trap 'rm -f "$n"' EXIT
{read} > "$n" || exit 5
[ "$(h "$n")" = '{new}' ] || {{ echo damaged; exit 6; }}
{check}m=644; [ -f "$t" ] && m=$(stat -c %a "$t" 2>/dev/null || stat -f %Lp "$t" 2>/dev/null || echo 644)
chmod "$m" "$n" 2>/dev/null || chmod 644 "$n" || exit 5
mv -f "$n" "$t" || exit 5
trap - EXIT
echo saved
"#,
        t = quoted(full),
        prefix = crate::edit_file::SAVE_PREFIX,
        // (Some `head` refuses a count of 0.)
        read = match text.len() {
            0 => ":".to_string(),
            n => format!("head -c {n}"),
        },
    )
}

/// `expect` is a sha256 in hex (or `""`, a file that was not there).
pub fn check_hash(expect: Option<&str>) -> Result<(), ApiError> {
    match expect.is_some_and(|e| !e.bytes().all(|b| b.is_ascii_hexdigit())) {
        true => Err(ApiError::new(ApiErrorCode::InvalidInput, "not a sha256")),
        false => Ok(()),
    }
}

/// How long a save in the guest may take.
pub const SAVE_SECS: u64 = 30;

/// Save `text` as the listed file `path` of `sandbox` ([`write_script`],
/// its bytes on the script's stdin over the exec channel). The new sha256;
/// a file that changed since it was opened is a `Conflict`
/// ([`crate::edit_file::CHANGED`]).
pub fn write(
    client: &SandboxClient,
    sandbox: &str,
    path: &str,
    text: &str,
    expect: Option<&str>,
) -> Result<String, ApiError> {
    check_hash(expect)?;
    crate::edit_file::check_text(text)?;
    let (full, _) = listed(sandbox, path)?;
    // What is there now must be a file that can be edited (`force` too).
    match read_whole(client, sandbox, path, crate::file_view::MAX_BYTES) {
        Ok((size, bytes)) => crate::edit_file::check_current(bytes.as_deref(), size)?,
        Err(e) if e.code == ApiErrorCode::NotFound => {}
        Err(e) => return Err(e),
    }
    let script = write_script(&full, text, expect);
    let deadline = Duration::from_secs(SAVE_SECS);
    let failed = |why: String| {
        ApiError::new(
            ApiErrorCode::Conflict,
            format!("The sandbox didn't save {path}: {why}"),
        )
    };
    let (out, code) = run_with(client, sandbox, script, text, deadline).map_err(failed)?;
    match code {
        Some(0) if out.trim() == "saved" => Ok(crate::skill_store::sha256_hex(text.as_bytes())),
        Some(SAVE_CHANGED) => Err(ApiError::new(
            ApiErrorCode::Conflict,
            crate::edit_file::CHANGED,
        )),
        Some(SAVE_NOT_A_FILE) => Err(ApiError::new(
            ApiErrorCode::NotFound,
            format!("{path} is no longer a file."),
        )),
        _ => Err(failed(match out.trim() {
            "" => "it ended early".to_string(),
            why => why.to_string(),
        })),
    }
}

/// Delete the guest's file `full` (an absolute path) as its workload user;
/// one that is not there is fine. A folder stays.
pub fn remove(client: &SandboxClient, sandbox: &str, full: &str) -> Result<(), ApiError> {
    let script = format!("rm -f -- {} && echo removed", quoted(full));
    let deadline = Duration::from_secs(SAVE_SECS);
    let failed = |why: String| {
        let name = full.rsplit('/').next().unwrap_or(full);
        ApiError::new(
            ApiErrorCode::Conflict,
            format!("The sandbox didn't delete {name}: {why}"),
        )
    };
    let (out, code) = run_with(client, sandbox, script, "", deadline).map_err(failed)?;
    match code {
        Some(0) if out.trim() == "removed" => Ok(()),
        _ => Err(failed("it refused".to_string())),
    }
}

/// The hidden and generated folders and files of `group` that a listing
/// leaves out (their names, once each), so a save can say so.
pub fn left_out(client: &SandboxClient, sandbox: &str, group: &str) -> Vec<String> {
    let skip: String = SKIP_DIRS
        .iter()
        .map(|d| format!(" -o -name '{d}'"))
        .collect();
    let start = match group {
        OTHER_FILES => ".".to_string(),
        g => format!("./{g}"),
    };
    // (The group's name comes from the guest's own listing: quoted for sh.)
    let quoted = format!("'{}'", start.replace('\'', r#"'\''"#));
    let script = format!(
        r#"cd "$HOME" 2>/dev/null || exit 0
find {quoted} -xdev \( ! -path {quoted} \( -name '.*'{skip} \) \) -prune -print0 2>/dev/null | head -c 65536 | od -An -v -tx1 | tr -d ' \n'"#
    );
    let Ok(answer) = run(client, sandbox, script, Duration::from_secs(WALK_SECS)) else {
        return Vec::new();
    };
    let mut out: Vec<String> = names(&answer)
        .unwrap_or_default()
        .iter()
        .filter_map(|raw| std::str::from_utf8(raw).ok())
        .filter_map(|p| p.rsplit('/').next())
        .map(str::to_string)
        .collect();
    out.sort();
    out.dedup();
    out
}

/// Forget `sandbox`'s listing (it was removed).
pub fn forget(sandbox: &str) {
    LAST.lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(sandbox);
}

/// Whether a path of the guest's answer would be listed (for tests).
#[cfg(test)]
pub(crate) fn accepts(raw: &[u8]) -> bool {
    relative(raw).is_some()
}

#[cfg(test)]
#[path = "guest_files_tests.rs"]
mod tests;
