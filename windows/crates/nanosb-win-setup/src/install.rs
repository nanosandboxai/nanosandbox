//! Per-user install and uninstall of a nanosandbox release (no admin).
//!
//! `nanosb-win-setup install` does what `install.ps1` does, as an
//! executable a package manager can run (winget's nested `exe` installer):
//! it verifies the release next to it against `SHA256SUMS`, copies `bin\`
//! into `<home>\bin`, appends exactly one entry to the user PATH, writes
//! `<home>\install.json` (the same record `install.ps1` writes, so either
//! uninstaller can remove either install) and registers the install in
//! Apps & features (HKCU, per user) with `uninstall` as its uninstall
//! command.
//!
//! `nanosb-win-setup uninstall` removes exactly what the record lists and
//! puts the user PATH back as it was before the install: unchanged since,
//! byte for byte; edited since, only our entry is dropped. Unlike winget's
//! portable packages it owns its PATH entry, so nothing is left behind.
//!
//! The registry, the PATH broadcast and removing the running executable
//! itself are behind [`Host`]; the logic here is tested on any OS.

use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// Apps & features key name under
/// `HKCU\Software\Microsoft\Windows\CurrentVersion\Uninstall` (the winget
/// manifest's `ProductCode`).
pub const ARP_KEY: &str = "nanosandbox";
/// Marks a home directory the installer created (kept by a plain
/// uninstall, so a later `--remove-data` still knows it is ours).
pub const CREATED_MARKER: &str = ".nanosb-created";
/// The install record, relative to the home.
pub const RECORD: &str = "install.json";

/// The default home: `NANOSB_HOME` if set and non-empty, else
/// `%USERPROFILE%\.nanosandbox` — the rule of `nanosb_platform::sys::nanosb_home`
/// and `install.ps1`, which this crate cannot depend on.
pub fn default_home() -> PathBuf {
    if let Some(d) = std::env::var_os("NANOSB_HOME").filter(|d| !d.is_empty()) {
        return PathBuf::from(d);
    }
    std::env::var_os("USERPROFILE")
        .filter(|d| !d.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir)
        .join(".nanosandbox")
}

/// What the machine-specific side does: the user PATH, Apps & features,
/// and deleting files (the running executable needs special handling).
pub trait Host {
    /// The user PATH as stored (unexpanded); `None` if there is none.
    fn user_path(&self) -> io::Result<Option<String>>;
    /// Store the user PATH (keeping its registry type) and tell running
    /// programs (Explorer) the environment changed.
    fn set_user_path(&self, value: &str) -> io::Result<()>;
    /// Register the install in Apps & features.
    fn register(&self, entry: &ArpEntry) -> io::Result<()>;
    /// Remove the Apps & features entry if it belongs to the install at `home`.
    fn unregister(&self, home: &Path) -> io::Result<()>;
    /// Delete one installed file.
    fn remove_file(&self, path: &Path) -> io::Result<()> {
        fs::remove_file(path)
    }
    /// Called once the uninstall succeeded (finishes deferred deletions).
    fn finish(&self) -> io::Result<()> {
        Ok(())
    }
}

/// Values of the Apps & features entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArpEntry {
    pub display_version: String,
    pub install_location: PathBuf,
    /// Command that uninstalls silently (also the plain uninstall string).
    pub uninstall: String,
    pub display_icon: PathBuf,
    pub estimated_size_kib: u32,
    /// `yyyymmdd`.
    pub install_date: String,
}

/// `<home>\install.json`, as `install.ps1` writes it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Record {
    pub version: u32,
    pub home: PathBuf,
    pub bin: PathBuf,
    pub files: Vec<String>,
    pub added_path: bool,
    #[serde(default)]
    pub path_suffix: Option<String>,
    #[serde(default)]
    pub created_home: bool,
    #[serde(default)]
    pub installed_at: Option<String>,
}

/// A verified release directory.
#[derive(Debug, Clone)]
pub struct Release {
    pub root: PathBuf,
    /// File names under `bin\`.
    pub files: Vec<String>,
    /// From the first line of `BUILDINFO.txt` (`nanosandbox <version> windows-amd64`).
    pub version: String,
}

fn invalid(msg: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, msg.into())
}

fn sha256_file(p: &Path) -> io::Result<String> {
    let mut h = Sha256::new();
    let mut f = fs::File::open(p)?;
    io::copy(&mut f, &mut h)?;
    Ok(h.finalize().iter().map(|b| format!("{b:02x}")).collect())
}

/// Verify every `bin/` entry of `<root>\SHA256SUMS` and read the version.
pub fn verify_release(root: &Path) -> io::Result<Release> {
    let sums_path = root.join("SHA256SUMS");
    let sums = fs::read_to_string(&sums_path)
        .map_err(|e| io::Error::new(e.kind(), format!("{}: {e}", sums_path.display())))?;
    let mut files = Vec::new();
    for line in sums.lines().filter(|l| !l.trim().is_empty()) {
        let (hash, rel) = line
            .split_once(char::is_whitespace)
            .ok_or_else(|| invalid(format!("bad SHA256SUMS line: {line}")))?;
        let rel = rel.trim_start().replace('\\', "/");
        let Some(name) = rel.strip_prefix("bin/") else {
            continue; // only bin\ is installed
        };
        if name.is_empty() || name.contains('/') || name == ".." {
            return Err(invalid(format!("unexpected entry in SHA256SUMS: {rel}")));
        }
        let p = root.join("bin").join(name);
        if !p.is_file() {
            return Err(invalid(format!("missing bin\\{name}")));
        }
        let actual = sha256_file(&p)?;
        if !actual.eq_ignore_ascii_case(hash) {
            return Err(invalid(format!(
                "SHA-256 mismatch for bin\\{name}: {actual} != {hash}"
            )));
        }
        files.push(name.to_string());
    }
    if files.is_empty() {
        return Err(invalid("no bin\\ files listed in SHA256SUMS"));
    }
    let info = fs::read_to_string(root.join("BUILDINFO.txt"))
        .map_err(|e| io::Error::new(e.kind(), format!("BUILDINFO.txt: {e}")))?;
    let version = info
        .lines()
        .next()
        .and_then(|l| {
            let mut w = l.split_whitespace();
            (w.next() == Some("nanosandbox"))
                .then(|| w.next())
                .flatten()
        })
        .ok_or_else(|| invalid("BUILDINFO.txt: first line is not 'nanosandbox <version> ...'"))?
        .to_string();
    Ok(Release {
        root: root.to_path_buf(),
        files,
        version,
    })
}

fn same_entry(a: &str, b: &str) -> bool {
    a.to_lowercase() == b.to_lowercase()
}

/// The PATH with `bin` appended, and the exact text appended; `None` if
/// `bin` is already an entry (case-insensitive, as Windows compares).
pub fn path_add(user_path: &str, bin: &str) -> Option<(String, String)> {
    if user_path.split(';').any(|e| same_entry(e, bin)) {
        return None;
    }
    let suffix = if user_path.is_empty() || user_path.ends_with(';') {
        bin.to_string()
    } else {
        format!(";{bin}")
    };
    Some((format!("{user_path}{suffix}"), suffix))
}

/// The PATH without our entry: unchanged since install (still ends with
/// `suffix`) → exactly the value before; edited since → only `bin` entries
/// dropped, everything else kept as is.
pub fn path_remove(user_path: &str, bin: &str, suffix: Option<&str>) -> String {
    if let Some(s) = suffix.filter(|s| !s.is_empty()) {
        if let Some(before) = user_path.strip_suffix(s) {
            return before.to_string();
        }
    }
    user_path
        .split(';')
        .filter(|e| !same_entry(e, bin))
        .collect::<Vec<_>>()
        .join(";")
}

/// JSON with every non-ASCII character escaped, so Windows PowerShell 5.1
/// (which reads files without a BOM as ANSI) gets the same paths back.
pub fn to_ascii_json<T: Serialize>(v: &T) -> String {
    let s = serde_json::to_string_pretty(v).expect("serialize");
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        if c.is_ascii() {
            out.push(c);
        } else {
            let mut buf = [0u16; 2];
            for u in c.encode_utf16(&mut buf) {
                out.push_str(&format!("\\u{u:04x}"));
            }
        }
    }
    out
}

/// Days since 1970-01-01 → (year, month, day), proleptic Gregorian.
fn civil(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (yoe + era * 400 + i64::from(m <= 2), m, d)
}

/// (`2026-12-16T10:20:30Z`, `20261216`) for `t`.
pub fn timestamps(t: SystemTime) -> (String, String) {
    let secs = t
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64);
    let (y, m, d) = civil(secs.div_euclid(86_400));
    let s = secs.rem_euclid(86_400);
    (
        format!(
            "{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}Z",
            s / 3600,
            s / 60 % 60,
            s % 60
        ),
        format!("{y:04}{m:02}{d:02}"),
    )
}

/// What to install.
#[derive(Debug, Clone)]
pub struct InstallOptions {
    /// The release directory (holds `SHA256SUMS`, `BUILDINFO.txt`, `bin\`).
    pub source: PathBuf,
    pub home: PathBuf,
    /// Leave the user PATH alone.
    pub no_path: bool,
}

fn ctx(e: io::Error, what: impl std::fmt::Display) -> io::Error {
    io::Error::new(e.kind(), format!("{what}: {e}"))
}

fn read_record(path: &Path) -> io::Result<Option<Record>> {
    match fs::read(path) {
        Ok(b) => {
            // Windows PowerShell may write a UTF-8 BOM.
            let b = b.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(&b);
            serde_json::from_slice(b)
                .map(Some)
                .map_err(|e| invalid(format!("{}: {e}", path.display())))
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(ctx(e, path.display())),
    }
}

fn write_record(path: &Path, rec: &Record) -> io::Result<()> {
    let mut f = fs::File::create(path).map_err(|e| ctx(e, path.display()))?;
    f.write_all(to_ascii_json(rec).as_bytes())?;
    f.write_all(b"\r\n")
}

/// Copy the release into `<home>\bin`, add the PATH entry, write the
/// record, register in Apps & features. Returns the record written.
pub fn install(host: &dyn Host, opts: &InstallOptions, log: &mut dyn Write) -> io::Result<Record> {
    let rel = verify_release(&opts.source)?;
    let home = &opts.home;
    let bin = home.join("bin");
    let src_bin = rel.root.join("bin");
    if let (Ok(a), Ok(b)) = (fs::canonicalize(&src_bin), fs::canonicalize(&bin)) {
        if a == b {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!(
                    "{} is the installed copy; run install from an unpacked release",
                    bin.display()
                ),
            ));
        }
    }

    let created_home = !home.exists();
    fs::create_dir_all(&bin).map_err(|e| ctx(e, bin.display()))?;
    let marker = home.join(CREATED_MARKER);
    if created_home {
        fs::write(&marker, "created by nanosb-win-setup install\r\n")?;
    }
    let record_path = home.join(RECORD);
    let prev = read_record(&record_path)?;

    let mut size: u64 = 0;
    for f in &rel.files {
        let dst = bin.join(f);
        fs::copy(src_bin.join(f), &dst).map_err(|e| {
            ctx(
                e,
                format_args!(
                    "copy {} (stop running sandboxes first: nanosb ps)",
                    dst.display()
                ),
            )
        })?;
        // The release may come from a download marked as from the internet;
        // SmartScreen would stop the unsigned executables. The files were
        // just verified against SHA256SUMS.
        let mut zone = dst.clone().into_os_string();
        zone.push(":Zone.Identifier");
        match fs::remove_file(&zone) {
            Ok(()) => {}
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(ctx(e, format_args!("unblock {}", dst.display()))),
        }
        size += fs::metadata(&dst)?.len();
    }
    writeln!(
        log,
        "installed {} files into {}",
        rel.files.len(),
        bin.display()
    )?;

    let bin_s = bin.to_string_lossy().into_owned();
    let mut added = None;
    if !opts.no_path {
        let current = host.user_path()?.unwrap_or_default();
        if let Some((new, suffix)) = path_add(&current, &bin_s) {
            host.set_user_path(&new)?;
            writeln!(
                log,
                "added {bin_s} to the user PATH (new terminals pick it up)"
            )?;
            added = Some(suffix);
        }
    }

    let (now, date) = timestamps(SystemTime::now());
    let mut files: Vec<String> = prev
        .as_ref()
        .map(|p| p.files.clone())
        .unwrap_or_default()
        .into_iter()
        .chain(rel.files.iter().cloned())
        .collect();
    files.sort();
    files.dedup();
    let rec = Record {
        version: 1,
        home: home.clone(),
        bin: bin.clone(),
        files,
        added_path: added.is_some() || prev.as_ref().is_some_and(|p| p.added_path),
        path_suffix: added
            .clone()
            .or_else(|| prev.as_ref().and_then(|p| p.path_suffix.clone())),
        created_home: marker.exists(),
        installed_at: Some(now),
    };
    write_record(&record_path, &rec)?;

    let setup = bin.join("nanosb-win-setup.exe");
    host.register(&ArpEntry {
        display_version: rel.version.clone(),
        install_location: home.clone(),
        uninstall: format!(
            "\"{}\" uninstall --home \"{}\"",
            setup.display(),
            home.display()
        ),
        display_icon: bin.join("nanosb.exe"),
        estimated_size_kib: u32::try_from(size.div_ceil(1024)).unwrap_or(u32::MAX),
        install_date: date,
    })?;
    writeln!(
        log,
        "registered nanosandbox {} in Apps & features",
        rel.version
    )?;
    Ok(rec)
}

/// Remove what the record at `<home>\install.json` lists.
pub fn uninstall(
    host: &dyn Host,
    home: &Path,
    remove_data: bool,
    log: &mut dyn Write,
) -> io::Result<()> {
    let record_path = home.join(RECORD);
    let rec = read_record(&record_path)?.ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::NotFound,
            format!(
                "no install record at {}: nothing to uninstall",
                record_path.display()
            ),
        )
    })?;

    // Files first: if one is in use, stop before touching PATH. This
    // executable goes last, so a failed run can be repeated.
    let me = std::env::current_exe()
        .ok()
        .and_then(|p| fs::canonicalize(p).ok());
    let mut files: Vec<PathBuf> = rec.files.iter().map(|f| rec.bin.join(f)).collect();
    files.sort_by_key(|p| fs::canonicalize(p).ok() == me && me.is_some());
    let mut removed = 0;
    for p in &files {
        if p.exists() {
            host.remove_file(p).map_err(|e| {
                ctx(
                    e,
                    format_args!(
                        "remove {} (stop running sandboxes first: nanosb ps)",
                        p.display()
                    ),
                )
            })?;
            removed += 1;
        }
    }
    if rec.bin.is_dir() && fs::read_dir(&rec.bin)?.next().is_none() {
        fs::remove_dir(&rec.bin)?;
    }
    writeln!(log, "removed {removed} files from {}", rec.bin.display())?;

    if rec.added_path {
        let bin_s = rec.bin.to_string_lossy();
        let current = host.user_path()?.unwrap_or_default();
        let new = path_remove(&current, &bin_s, rec.path_suffix.as_deref());
        if new != current {
            host.set_user_path(&new)?;
        }
        writeln!(log, "removed {bin_s} from the user PATH")?;
    }

    host.unregister(&rec.home)?;
    fs::remove_file(&record_path)?;
    let marker = rec.home.join(CREATED_MARKER);
    if remove_data {
        if marker.exists() {
            fs::remove_dir_all(&rec.home).map_err(|e| ctx(e, rec.home.display()))?;
            writeln!(log, "removed {}", rec.home.display())?;
        } else {
            writeln!(
                log,
                "warning: {} existed before install; left in place",
                rec.home.display()
            )?;
        }
    } else if rec.home.is_dir() {
        // Nothing left but our marker: remove the empty home.
        let left = fs::read_dir(&rec.home)?
            .filter_map(Result::ok)
            .any(|e| e.file_name() != CREATED_MARKER);
        if !left {
            fs::remove_dir_all(&rec.home)?;
        }
    }
    host.finish()?;
    writeln!(log, "nanosandbox uninstalled.")?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    #[derive(Default)]
    struct Fake {
        path: RefCell<Option<String>>,
        arp: RefCell<Option<ArpEntry>>,
    }
    impl Host for Fake {
        fn user_path(&self) -> io::Result<Option<String>> {
            Ok(self.path.borrow().clone())
        }
        fn set_user_path(&self, v: &str) -> io::Result<()> {
            *self.path.borrow_mut() = Some(v.to_string());
            Ok(())
        }
        fn register(&self, e: &ArpEntry) -> io::Result<()> {
            *self.arp.borrow_mut() = Some(e.clone());
            Ok(())
        }
        fn unregister(&self, home: &Path) -> io::Result<()> {
            let mut a = self.arp.borrow_mut();
            if a.as_ref().is_some_and(|e| e.install_location == home) {
                *a = None;
            }
            Ok(())
        }
    }

    fn sha(b: &[u8]) -> String {
        Sha256::digest(b)
            .iter()
            .map(|x| format!("{x:02x}"))
            .collect()
    }

    fn release(dir: &Path) -> PathBuf {
        let root = dir.join("release ü");
        fs::create_dir_all(root.join("bin")).unwrap();
        let files: [(&str, &[u8]); 3] = [
            ("nanosb.exe", b"nanosb"),
            ("nanosb-win-setup.exe", b"setup"),
            ("krun.dll", b"krun"),
        ];
        let mut sums = String::new();
        for (n, b) in files {
            fs::write(root.join("bin").join(n), b).unwrap();
            sums += &format!("{}  bin/{n}\n", sha(b));
        }
        fs::write(root.join("LICENSE"), b"x").unwrap();
        sums += &format!("{}  LICENSE\n", sha(b"x"));
        fs::write(root.join("SHA256SUMS"), sums).unwrap();
        fs::write(
            root.join("BUILDINFO.txt"),
            "nanosandbox 0.3.0 windows-amd64\nnanosandbox commit: abc\n",
        )
        .unwrap();
        root
    }

    #[test]
    fn path_add_and_remove_round_trip_byte_for_byte() {
        for before in ["", "C:\\a", "C:\\a;", "C:\\a;;%USERPROFILE%\\b"] {
            let (after, suffix) = path_add(before, "C:\\h\\bin").unwrap();
            assert!(after.split(';').any(|e| e == "C:\\h\\bin"));
            assert_eq!(path_remove(&after, "C:\\h\\bin", Some(&suffix)), before);
        }
        assert!(path_add("C:\\a;c:\\H\\BIN", "C:\\h\\bin").is_none());
    }

    #[test]
    fn path_remove_after_edit_drops_only_our_entry() {
        let p = "C:\\a;C:\\h\\bin;C:\\later";
        assert_eq!(
            path_remove(p, "C:\\h\\bin", Some(";C:\\h\\bin")),
            "C:\\a;C:\\later"
        );
        assert_eq!(path_remove("C:\\a", "C:\\h\\bin", None), "C:\\a");
    }

    #[test]
    fn ascii_json_escapes_non_ascii() {
        let s = to_ascii_json(&serde_json::json!({"p": "C:\\Users\\Jürgen\\😀"}));
        assert!(s.is_ascii());
        let v: serde_json::Value = serde_json::from_str(&s).unwrap();
        assert_eq!(v["p"], "C:\\Users\\Jürgen\\😀");
    }

    #[test]
    fn timestamps_are_utc_calendar_dates() {
        let t = UNIX_EPOCH + std::time::Duration::from_secs(1_797_416_430); // 2026-12-16T10:20:30Z
        assert_eq!(
            timestamps(t),
            ("2026-12-16T10:20:30Z".into(), "20261216".into())
        );
        assert_eq!(timestamps(UNIX_EPOCH).1, "19700101");
        let leap = UNIX_EPOCH + std::time::Duration::from_secs(951_782_400); // 2000-02-29
        assert_eq!(timestamps(leap).1, "20000229");
    }

    #[test]
    fn verify_rejects_tampered_and_missing_files() {
        let t = tempfile::tempdir().unwrap();
        let root = release(t.path());
        let r = verify_release(&root).unwrap();
        assert_eq!(r.version, "0.3.0");
        assert_eq!(r.files.len(), 3);
        fs::write(root.join("bin/krun.dll"), b"evil").unwrap();
        assert!(verify_release(&root)
            .unwrap_err()
            .to_string()
            .contains("mismatch"));
        fs::remove_file(root.join("bin/krun.dll")).unwrap();
        assert!(verify_release(&root)
            .unwrap_err()
            .to_string()
            .contains("missing"));
    }

    #[test]
    fn install_then_uninstall_restores_everything() {
        let t = tempfile::tempdir().unwrap();
        let root = release(t.path());
        let home = t.path().join("home ü");
        let host = Fake::default();
        *host.path.borrow_mut() = Some("C:\\a;%X%\\b".into());
        let mut log = Vec::new();
        let opts = InstallOptions {
            source: root.clone(),
            home: home.clone(),
            no_path: false,
        };
        let rec = install(&host, &opts, &mut log).unwrap();
        assert_eq!(rec.files.len(), 3);
        assert!(rec.added_path && rec.created_home);
        assert!(home.join("bin/nanosb.exe").is_file());
        let arp = host.arp.borrow().clone().unwrap();
        assert_eq!(arp.display_version, "0.3.0");
        assert!(arp.uninstall.contains("uninstall --home"));
        let path = host.path.borrow().clone().unwrap();
        assert!(path.ends_with(&*home.join("bin").to_string_lossy()));
        // The record is ASCII JSON a PowerShell reader can parse.
        let raw = fs::read_to_string(home.join(RECORD)).unwrap();
        assert!(raw.is_ascii());

        // Installing again (an upgrade) adds no second PATH entry.
        install(&host, &opts, &mut log).unwrap();
        assert_eq!(host.path.borrow().clone().unwrap(), path);

        uninstall(&host, &home, false, &mut log).unwrap();
        assert_eq!(host.path.borrow().as_deref(), Some("C:\\a;%X%\\b"));
        assert!(host.arp.borrow().is_none());
        assert!(!home.exists(), "empty home removed");
        assert!(root.join("bin/nanosb.exe").is_file(), "release untouched");
    }

    #[test]
    fn uninstall_keeps_user_data_unless_asked() {
        let t = tempfile::tempdir().unwrap();
        let root = release(t.path());
        let home = t.path().join("h");
        let host = Fake::default();
        let opts = InstallOptions {
            source: root,
            home: home.clone(),
            no_path: false,
        };
        let mut log = Vec::new();
        install(&host, &opts, &mut log).unwrap();
        assert_eq!(
            host.path.borrow().as_deref(),
            Some(&*home.join("bin").to_string_lossy())
        );
        fs::create_dir_all(home.join("state")).unwrap();
        fs::write(home.join("state/x"), b"data").unwrap();
        uninstall(&host, &home, false, &mut log).unwrap();
        assert!(home.join("state/x").is_file());
        assert!(!home.join("bin").exists());
        assert_eq!(host.path.borrow().as_deref(), Some(""));

        install(&host, &opts, &mut log).unwrap();
        uninstall(&host, &home, true, &mut log).unwrap();
        assert!(!home.exists(), "--remove-data removes a home we created");
    }

    #[test]
    fn existing_home_is_never_removed() {
        let t = tempfile::tempdir().unwrap();
        let root = release(t.path());
        let home = t.path().join("h");
        fs::create_dir_all(&home).unwrap();
        let host = Fake::default();
        let opts = InstallOptions {
            source: root,
            home: home.clone(),
            no_path: true,
        };
        let mut log = Vec::new();
        let rec = install(&host, &opts, &mut log).unwrap();
        assert!(!rec.added_path && !rec.created_home);
        assert!(host.path.borrow().is_none());
        uninstall(&host, &home, true, &mut log).unwrap();
        assert!(home.is_dir());
        assert!(!home.join("bin").exists());
    }

    #[test]
    fn record_written_by_install_ps1_is_read() {
        let t = tempfile::tempdir().unwrap();
        let home = t.path().join("h");
        fs::create_dir_all(home.join("bin")).unwrap();
        fs::write(home.join("bin/nanosb.exe"), b"x").unwrap();
        let ps = format!(
            "\u{feff}{{\r\n    \"version\":  1,\r\n    \"home\":  {h},\r\n    \"bin\":  {b},\r\n    \
             \"files\":  [\r\n                  \"nanosb.exe\"\r\n              ],\r\n    \
             \"added_path\":  true,\r\n    \"path_suffix\":  \";{bs}\",\r\n    \
             \"created_home\":  false,\r\n    \"installed_at\":  \"2026-12-16T10:00:00.0000000Z\"\r\n}}",
            h = serde_json::to_string(&home).unwrap(),
            b = serde_json::to_string(&home.join("bin")).unwrap(),
            bs = home.join("bin").to_string_lossy().replace('\\', "\\\\"),
        );
        fs::write(home.join(RECORD), ps).unwrap();
        let host = Fake::default();
        let bin = home.join("bin").to_string_lossy().into_owned();
        *host.path.borrow_mut() = Some(format!("C:\\a;{bin}"));
        uninstall(&host, &home, false, &mut Vec::new()).unwrap();
        assert_eq!(host.path.borrow().as_deref(), Some("C:\\a"));
        assert!(!home.join("bin").exists());
    }

    #[test]
    fn install_refuses_its_own_installed_copy() {
        let t = tempfile::tempdir().unwrap();
        let root = release(t.path());
        let host = Fake::default();
        let err = install(
            &host,
            &InstallOptions {
                source: root.clone(),
                home: root.clone(),
                no_path: true,
            },
            &mut Vec::new(),
        )
        .unwrap_err();
        assert!(err.to_string().contains("installed copy"));
    }
}
