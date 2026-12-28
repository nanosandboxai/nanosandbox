//! What `upgrade_live` needs around its cases: the published files of an old
//! release, an installation laid out as `install.sh` / `install.ps1` lay it
//! out, programs run with a time limit, and the table of cases.
#![allow(dead_code)]

#[path = "../live_common/hub.rs"]
mod hub;
use hub::hub;

use std::ffi::OsStr;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use sha2::{Digest, Sha256};

#[cfg(unix)]
pub mod pty;

pub const EXE: &str = std::env::consts::EXE_SUFFIX;

/// A published release.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Old {
    V030,
    V040Rc5,
}

/// `(file, sha256)`: the digest GitHub publishes for the release file (and,
/// where the release has one, its `.sha256` / `checksums.sha256`).
type Asset = (&'static str, &'static str);

impl Old {
    pub fn tag(self) -> &'static str {
        match self {
            Old::V030 => "v0.3.0",
            Old::V040Rc5 => "v0.4.0-rc5",
        }
    }

    pub fn version(self) -> &'static str {
        &self.tag()[1..]
    }

    /// What `install.sh` (`install.ps1` on Windows) installs from: the archive
    /// with the runtime, and the CLI where it is a file of its own.
    fn assets(self) -> (Asset, Option<Asset>) {
        let (os, arch) = (std::env::consts::OS, std::env::consts::ARCH);
        match (self, os, arch) {
            (Old::V030, "macos", "aarch64") => (
                (
                    "nanosandbox-runtime-darwin-arm64.tar.gz",
                    "a58f29c7f01cb544db32a8e79ca2445c3d6ec34b59a336080821e76aa0143f5d",
                ),
                Some((
                    "nanosb",
                    "6106274d8280210dea3616372617c50942fccd1b8987a3bc63cdf9175a38330a",
                )),
            ),
            (Old::V030, "linux", "x86_64") => (
                (
                    "nanosandbox-runtime-linux-x86_64.tar.gz",
                    "d40ae80d6b531d1c25f2996c7f558c7cdc6e789347e8e22fd0b4f8d996edd1c7",
                ),
                Some((
                    "nanosb-linux-amd64",
                    "9dbe4208ac2ec89eda427ec79bb9ce0eaaca6ea9bd423c19aa965f4e5af339fb",
                )),
            ),
            (Old::V030, "linux", "aarch64") => (
                (
                    "nanosandbox-runtime-linux-arm64.tar.gz",
                    "d6413c3d52e7bd256d1a4f14de2c83324af0f23eda493e4d6fe2676da47d686b",
                ),
                Some((
                    "nanosb-linux-arm64",
                    "c396359301f38f6db510728b3a0eedef61d15edbd3f0e9a62528acf4287737b1",
                )),
            ),
            (Old::V040Rc5, "macos", "aarch64") => (
                (
                    "nanosandbox-runtime-darwin-arm64.tar.gz",
                    "a4966b99085560309464ab4cb4f55fd634ef2acf5894c3ea18c8e0c7fb77057b",
                ),
                Some((
                    "nanosb",
                    "0d759c5c0a61d3372ae2c6593c1bf588687292438dfedb8bf544647d1e389725",
                )),
            ),
            (Old::V040Rc5, "linux", "x86_64") => (
                (
                    "nanosandbox-runtime-linux-x86_64.tar.gz",
                    "a0dfa6c7df4e8d719bfbfbdb70a6e7dfbf958b1aa90fece8eb1e5d91a4d8aafa",
                ),
                Some((
                    "nanosb-linux-amd64",
                    "d410b21cad531c071e09d383650558abba35947abdb17b16099e42e0031d36dc",
                )),
            ),
            (Old::V040Rc5, "linux", "aarch64") => (
                (
                    "nanosandbox-runtime-linux-arm64.tar.gz",
                    "851876cf5b52db8174d671b9272e9a60a2c629007c1001d44e9bc9cddfb2d3c5",
                ),
                Some((
                    "nanosb-linux-arm64",
                    "ddc2193a4aa78cdfdbfeb278293d0c913523c8d3c8aa4bd327e04aa01138d961",
                )),
            ),
            (Old::V040Rc5, "windows", "x86_64") => (
                (
                    "nanosb-windows-amd64.zip",
                    "03597e5dbc4e1d7a8db8f52d261dce314fe39581a4f31a6ac1904674537e16b0",
                ),
                None,
            ),
            _ => panic!("{} was not published for {os} {arch}", self.tag()),
        }
    }

    /// Installs this release into `home`, as its installer does.
    pub fn install(self, home: &Path) {
        let (archive, cli) = self.assets();
        let archive = fetch(self.tag(), archive);
        std::fs::create_dir_all(home).unwrap();
        // The zip holds `bin\` (and the installer's own files), the tarball
        // `bin/`, `libs/` and `guest-bin/`: the layout of the home.
        // (Windows' own: the one of Git for Windows opens no zip.)
        let tar = match std::env::var_os("SystemRoot").filter(|_| cfg!(windows)) {
            Some(windows) => PathBuf::from(windows).join("System32").join("tar.exe"),
            None => "tar".into(),
        };
        let out = Command::new(tar)
            .arg("-xf")
            .arg(&archive)
            .arg("-C")
            .arg(home)
            .output()
            .expect("tar");
        assert!(out.status.success(), "tar {}: {out:?}", archive.display());
        if let Some(cli) = cli {
            place(&fetch(self.tag(), cli), &home.join("bin").join("nanosb")).unwrap();
        }
        let said = std::process::Command::new(home.join("bin").join(format!("nanosb{EXE}")))
            .arg("--version")
            .output()
            .expect("the old nanosb");
        assert_eq!(
            String::from_utf8_lossy(&said.stdout).trim(),
            format!("nanosb {}", self.version())
        );
    }
}

/// The checked file of a release, from `NANOSB_UPGRADE_CACHE` (default
/// `<temp dir>/nanosb-upgrade-cache`) or downloaded into it.
fn fetch(tag: &str, (name, sha256): Asset) -> PathBuf {
    let dir = config().cache.join(tag);
    let file = dir.join(name);
    let hash = |file: &Path| {
        std::fs::read(file).ok().map(|bytes| {
            Sha256::digest(bytes)
                .iter()
                .fold(String::new(), |mut s, b| {
                    write!(s, "{b:02x}").unwrap();
                    s
                })
        })
    };
    if hash(&file).as_deref() == Some(sha256) {
        return file;
    }
    std::fs::create_dir_all(&dir).unwrap();
    let part = dir.join(format!("{name}.{}.part", std::process::id()));
    let url =
        format!("https://github.com/nanosandboxai/nanosandbox/releases/download/{tag}/{name}");
    let out = Command::new("curl")
        .args(["-fsSL", "--retry", "3", "-o"])
        .arg(&part)
        .arg(&url)
        .output()
        .expect("curl");
    assert!(out.status.success(), "{url}: {out:?}");
    let got = hash(&part).unwrap();
    assert_eq!(got, sha256, "{url} is not the published file");
    std::fs::rename(&part, &file).unwrap();
    file
}

/// Puts `from` at `to` as a new file, as the installers do: a running program
/// keeps the file it was started from. On Windows that file can't be replaced
/// while it runs; then an error.
pub fn place(from: &Path, to: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(to.parent().unwrap())?;
    if cfg!(windows) {
        // As `install.ps1`: Copy-Item -Force.
        return std::fs::copy(from, to).map(|_| ());
    }
    let new = to.with_extension("new");
    let _ = std::fs::remove_file(&new);
    std::fs::copy(from, &new)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&new, std::fs::Permissions::from_mode(0o755))?;
    }
    std::fs::rename(&new, to)
}

/// What the suite was given, read before it changes its environment.
pub struct Config {
    pub cache: PathBuf,
    pub image: String,
    /// The files of the new version: where from, and where in the home.
    pub new: Vec<(PathBuf, String)>,
    pub keep: bool,
}

pub fn config() -> &'static Config {
    static CONFIG: OnceLock<Config> = OnceLock::new();
    CONFIG.get_or_init(|| {
        let var = |name: &str| std::env::var_os(name).filter(|v| !v.is_empty());
        let runtime = var("NANOSB_RUNTIME_BIN")
            .map(PathBuf::from)
            .unwrap_or_else(|| {
                panic!("NANOSB_RUNTIME_BIN: the new nanosb-runtime (macOS: codesigned)")
            });
        let cli = var("NANOSB_CLI")
            .map(PathBuf::from)
            .unwrap_or_else(|| runtime.with_file_name(format!("nanosb{EXE}")));
        let mut new = vec![
            (cli, format!("bin/nanosb{EXE}")),
            (runtime.clone(), format!("bin/nanosb-runtime{EXE}")),
        ];
        if cfg!(windows) {
            let deps = var("NANOSB_DEPS_DIR")
                .map(PathBuf::from)
                .unwrap_or_else(|| runtime.parent().unwrap().to_path_buf());
            for file in [
                "gvproxy.exe",
                "krun.dll",
                "libkrunfw.dll",
                "libkrunfw.docker-netfilter",
                "krun-init",
                "exec-agent",
            ] {
                new.push((deps.join(file), format!("bin/{file}")));
            }
        } else {
            let home = PathBuf::from(var("NANOSB_HOME").expect(
                "NANOSB_HOME: a folder with the new version's bin/gvproxy, libs/ and guest-bin/",
            ));
            for file in ["bin/gvproxy", "guest-bin/exec-agent"] {
                new.push((home.join(file), file.to_string()));
            }
            for lib in std::fs::read_dir(home.join("libs"))
                .expect("libs")
                .flatten()
            {
                let name = lib.file_name().into_string().unwrap();
                new.push((lib.path(), format!("libs/{name}")));
            }
        }
        for (from, _) in &new {
            assert!(from.exists(), "missing: {}", from.display());
        }
        Config {
            cache: var("NANOSB_UPGRADE_CACHE")
                .map(PathBuf::from)
                .unwrap_or_else(|| std::env::temp_dir().join("nanosb-upgrade-cache")),
            // On Windows a project on the sandbox's own disk needs git in it.
            image: if cfg!(windows) {
                std::env::var("NANOSB_GIT_TEST_IMAGE")
                    .unwrap_or_else(|_| hub("docker.io/alpine/git:latest"))
            } else {
                std::env::var("NANOSB_TEST_IMAGE").unwrap_or_else(|_| hub("library/alpine:latest"))
            },
            new,
            keep: var("NANOSB_UPGRADE_KEEP").is_some(),
        }
    })
}

/// What a program said.
#[derive(Debug, Clone)]
pub struct Said {
    /// The command, for a message.
    pub cmd: String,
    pub code: Option<i32>,
    pub out: String,
    pub err: String,
}

impl Said {
    pub fn all(&self) -> String {
        format!("{}{}", self.out, self.err)
    }

    /// Its standard output, when it ended with 0.
    pub fn ok(self) -> Result<String, String> {
        match self.code {
            Some(0) => Ok(self.out),
            code => Err(format!(
                "{}: exit code {code:?}; it said {:?}, and on stderr {:?}",
                self.cmd, self.out, self.err
            )),
        }
    }
}

/// Runs `cmd` for at most `secs`. Its output goes to files: a supervisor that
/// it starts and leaves would hold a pipe open.
pub fn run(cmd: &mut Command, secs: u64) -> Said {
    let mut child = Recorded::start(cmd);
    let deadline = Instant::now() + Duration::from_secs(secs);
    loop {
        if let Some(status) = child.child.try_wait().unwrap() {
            return child.said(status.code());
        }
        if Instant::now() > deadline {
            let _ = child.child.kill();
            let _ = child.child.wait();
            let mut said = child.said(None);
            write!(said.err, "\n(ended by the test after {secs} s: {cmd:?})").unwrap();
            return said;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// A program whose output is kept.
pub struct Recorded {
    pub child: Child,
    cmd: String,
    out: tempfile::NamedTempFile,
    err: tempfile::NamedTempFile,
}

impl Recorded {
    pub fn start(cmd: &mut Command) -> Self {
        let out = tempfile::NamedTempFile::new().unwrap();
        let err = tempfile::NamedTempFile::new().unwrap();
        let child = cmd
            .stdin(Stdio::null())
            .stdout(out.reopen().unwrap())
            .stderr(err.reopen().unwrap())
            .spawn()
            .unwrap_or_else(|e| panic!("{cmd:?}: {e}"));
        let words = std::iter::once(cmd.get_program()).chain(cmd.get_args());
        let words: Vec<_> = words.map(|w| w.to_string_lossy()).collect();
        let cmd = words.join(" ");
        Self {
            child,
            cmd,
            out,
            err,
        }
    }

    pub fn said(&self, code: Option<i32>) -> Said {
        let read = |f: &tempfile::NamedTempFile| {
            String::from_utf8_lossy(&std::fs::read(f.path()).unwrap_or_default()).into_owned()
        };
        Said {
            cmd: self.cmd.clone(),
            code,
            out: read(&self.out),
            err: read(&self.err),
        }
    }
}

pub fn git(dir: &Path, args: &[&str]) -> Result<String, String> {
    let mut cmd = Command::new("git");
    cmd.args(["-c", "core.autocrlf=false", "-c", "user.name=t"])
        .args(["-c", "user.email=t@t", "-C"])
        .arg(dir)
        .args(args);
    run(&mut cmd, 60).ok().map(|out| out.trim().to_string())
}

/// Tries `f` until it gives something, for at most `secs`; its last error then.
pub fn within<T>(secs: u64, mut f: impl FnMut() -> Result<T, String>) -> Result<T, String> {
    let deadline = Instant::now() + Duration::from_secs(secs);
    loop {
        match f() {
            Ok(value) => return Ok(value),
            Err(why) if Instant::now() > deadline => {
                return Err(format!("not within {secs} s: {why}"))
            }
            Err(_) => std::thread::sleep(Duration::from_millis(300)),
        }
    }
}

/// `Err(why)` unless `cond`.
pub fn check(cond: bool, why: impl FnOnce() -> String) -> Result<(), String> {
    if cond {
        Ok(())
    } else {
        Err(why())
    }
}

/// The cases of one upgrade: every one is run, and the test fails at the end
/// with those that did.
pub struct Cases {
    from: &'static str,
    rows: Vec<(String, Result<(), String>)>,
}

impl Cases {
    pub fn new(from: &'static str) -> Self {
        Self {
            from,
            rows: Vec::new(),
        }
    }

    /// Nothing else can be asked, because of `why`: the test ends here.
    pub fn give_up(&mut self, why: &str) -> ! {
        self.case("everything else", || Err(why.to_string()));
        let rows = std::mem::take(&mut self.rows);
        let from = self.from;
        Self { from, rows }.finish();
        unreachable!("a case has failed")
    }

    /// Something that the cases need: a case of its own, and `None` when it failed.
    pub fn prepared<T>(&mut self, what: &str, f: impl FnOnce() -> T) -> Option<T> {
        let mut made = None;
        self.case(&format!("prepared: {what}"), || {
            made = Some(f());
            Ok(())
        });
        made
    }

    pub fn case(&mut self, name: &str, f: impl FnOnce() -> Result<(), String>) {
        let started = Instant::now();
        let result =
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(f)).unwrap_or_else(|p| {
                Err(p
                    .downcast_ref::<String>()
                    .cloned()
                    .or_else(|| p.downcast_ref::<&str>().map(|s| s.to_string()))
                    .unwrap_or_else(|| "panicked".into()))
            });
        let secs = started.elapsed().as_secs_f32();
        match &result {
            Ok(()) => eprintln!("PASS {}: {name} ({secs:.1} s)", self.from),
            Err(why) => eprintln!("FAIL {}: {name} ({secs:.1} s)\n     {why}", self.from),
        }
        self.rows.push((name.to_string(), result));
    }

    pub fn finish(self) {
        let mut failed = String::new();
        for (name, result) in &self.rows {
            if let Err(why) = result {
                writeln!(failed, "- {name}: {}", why.trim()).unwrap();
            }
        }
        let bad = self.rows.iter().filter(|(_, r)| r.is_err()).count();
        eprintln!("{}: {} cases, {bad} failed", self.from, self.rows.len());
        assert!(bad == 0, "after an upgrade from {}:\n{failed}", self.from);
    }
}

/// Ends the processes that name `root` in their command line (they are this
/// test's: `root` has its process id in it).
pub fn end_all_of(root: &Path) {
    let root = root.to_string_lossy();
    assert!(root.contains(&std::process::id().to_string()), "{root}");
    if cfg!(windows) {
        let script = format!(
            "Get-CimInstance Win32_Process | Where-Object {{ $_.ExecutablePath -and \
             $_.ExecutablePath.StartsWith('{root}', 'OrdinalIgnoreCase') }} | ForEach-Object {{ \
             Stop-Process -Id $_.ProcessId -Force }}"
        );
        let _ = Command::new("powershell")
            .args(["-NoProfile", "-NonInteractive", "-Command", &script])
            .output();
    } else {
        for signal in ["-TERM", "-KILL"] {
            let ended = Command::new("pkill")
                .args([signal, "-f", "--"])
                .arg(root.as_ref())
                .status();
            if ended.is_ok_and(|s| s.success()) {
                std::thread::sleep(Duration::from_secs(2));
            }
        }
    }
}

/// `program args…` with the environment of this process.
pub fn command(program: &Path, args: &[impl AsRef<OsStr>]) -> Command {
    let mut cmd = Command::new(program);
    cmd.args(args);
    cmd
}
