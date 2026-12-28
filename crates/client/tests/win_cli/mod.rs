//! Helpers for the Windows `nanosb.exe` live suites: the binary, a private
//! nanosandbox home, command runners and small assertions.
#![allow(dead_code)]

#[path = "../live_common/images.rs"]
mod images;

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

/// `nanosb.exe`: `NANOSB_BIN`, else next to `NANOSB_RUNTIME_BIN`, else above
/// the test binary.
pub fn nanosb_bin() -> PathBuf {
    if let Some(p) = std::env::var_os("NANOSB_BIN") {
        return PathBuf::from(p);
    }
    if let Some(p) = std::env::var_os("NANOSB_RUNTIME_BIN") {
        if let Some(dir) = Path::new(&p).parent() {
            let exe = dir.join("nanosb.exe");
            if exe.exists() {
                return exe;
            }
        }
    }
    let exe = std::env::current_exe().unwrap();
    exe.ancestors()
        .skip(1)
        .map(|dir| dir.join("nanosb.exe"))
        .find(|p| p.exists())
        .unwrap_or_else(|| panic!("nanosb.exe not found above {}", exe.display()))
}

/// The suite's own nanosandbox home: a path with a space and a non-ASCII
/// character (`NANOSB_CLI_TEST_HOME` overrides). Shared by every test of one
/// test binary, so images are pulled once.
pub fn home() -> &'static Path {
    static HOME: OnceLock<PathBuf> = OnceLock::new();
    HOME.get_or_init(|| {
        let h = std::env::var_os("NANOSB_CLI_TEST_HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from(format!(r"C:\nsb cli-ü-{}", std::process::id())));
        std::fs::create_dir_all(&h).unwrap();
        h
    })
}

/// A scratch directory under the home.
pub fn scratch(name: &str) -> PathBuf {
    let d = home().join("scratch").join(name);
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

/// A unique sandbox name for this run.
pub fn uniq(tag: &str) -> String {
    format!("{tag}-{}", std::process::id() % 100000)
}

pub fn cmd(args: &[&str]) -> Command {
    let mut c = Command::new(nanosb_bin());
    c.args(args).env("NANOSB_HOME", home()).env("NO_COLOR", "1");
    c
}

/// Result of one `nanosb` call.
#[derive(Debug)]
pub struct Run {
    pub code: i32,
    pub out: String,
    pub err: String,
    pub args: String,
}

impl Run {
    fn from(args: &[&str], o: Output) -> Self {
        Run {
            code: o.status.code().unwrap_or(-1),
            out: String::from_utf8_lossy(&o.stdout).into_owned(),
            err: String::from_utf8_lossy(&o.stderr).into_owned(),
            args: args.join(" "),
        }
    }
    #[track_caller]
    pub fn ok(self) -> Self {
        if self.code != 0 {
            self.print_supervisor_log();
        }
        assert_eq!(self.code, 0, "nanosb {} failed: {self:#?}", self.args);
        self
    }
    /// A start that fails points at the sandbox's supervisor.log, which the
    /// test's cleanup removes: print it first.
    fn print_supervisor_log(&self) {
        let mut words = self.args.split(' ');
        let Some(name) = words.find(|w| *w == "--name").and_then(|_| words.next()) else {
            return;
        };
        let log = home()
            .join("sandboxes")
            .join(name)
            .join("logs")
            .join("supervisor.log");
        match std::fs::read_to_string(&log) {
            Ok(text) => eprintln!("--- {}:\n{text}", log.display()),
            Err(e) => eprintln!("--- {}: {e}", log.display()),
        }
    }
    #[track_caller]
    pub fn code(self, want: i32) -> Self {
        assert_eq!(self.code, want, "nanosb {}: {self:#?}", self.args);
        self
    }
    #[track_caller]
    pub fn fails(self) -> Self {
        assert_ne!(
            self.code, 0,
            "nanosb {} unexpectedly succeeded: {self:#?}",
            self.args
        );
        self
    }
    #[track_caller]
    pub fn json(&self) -> serde_json::Value {
        serde_json::from_str(self.out.trim())
            .unwrap_or_else(|e| panic!("nanosb {}: stdout is not JSON ({e}): {self:#?}", self.args))
    }
    #[track_caller]
    pub fn has(self, needle: &str) -> Self {
        assert!(
            self.out.contains(needle) || self.err.contains(needle),
            "nanosb {}: expected {needle:?} in output: {self:#?}",
            self.args
        );
        self
    }
}

/// Run `nanosb args...` to completion (stdin closed).
pub fn nanosb(args: &[&str]) -> Run {
    let o = cmd(args)
        .stdin(Stdio::null())
        .output()
        .unwrap_or_else(|e| panic!("spawn nanosb {args:?}: {e}"));
    let r = Run::from(args, o);
    eprintln!("$ nanosb {} -> {}", r.args, r.code);
    r
}

/// Run `nanosb args...` in a directory.
pub fn nanosb_in(dir: &Path, args: &[&str]) -> Run {
    let o = cmd(args)
        .current_dir(dir)
        .stdin(Stdio::null())
        .output()
        .unwrap_or_else(|e| panic!("spawn nanosb {args:?}: {e}"));
    let r = Run::from(args, o);
    eprintln!("$ (in {}) nanosb {} -> {}", dir.display(), r.args, r.code);
    r
}

/// Start `nanosb args...` with piped stdin/stdout/stderr.
pub fn spawn(args: &[&str]) -> Child {
    cmd(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap_or_else(|e| panic!("spawn nanosb {args:?}: {e}"))
}

/// [`nanosb`] with a limit: past it the process is killed and the test fails.
pub fn nanosb_within(limit: Duration, args: &[&str]) -> Run {
    let mut child = cmd(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap_or_else(|e| panic!("spawn nanosb {args:?}: {e}"));
    let out = drain(child.stdout.take().unwrap());
    let err = drain(child.stderr.take().unwrap());
    let deadline = Instant::now() + limit;
    let status = loop {
        if let Some(status) = child.try_wait().expect("wait for nanosb") {
            break status;
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            panic!(
                "nanosb {} did not end within {limit:?}: is it waiting for input?",
                args.join(" ")
            );
        }
        std::thread::sleep(Duration::from_millis(50));
    };
    let r = Run::from(
        args,
        Output {
            status,
            stdout: out.join().unwrap(),
            stderr: err.join().unwrap(),
        },
    );
    eprintln!("$ nanosb {} -> {}", r.args, r.code);
    r
}

/// Read a pipe to its end on a thread, so the child never waits for a reader.
fn drain(mut from: impl std::io::Read + Send + 'static) -> std::thread::JoinHandle<Vec<u8>> {
    std::thread::spawn(move || {
        let mut all = Vec::new();
        let _ = from.read_to_end(&mut all);
        all
    })
}

/// `sh -c script` in a sandbox, retried while the exec channel comes up.
pub fn sh(name: &str, script: &str) -> Run {
    sh_by(nanosb, name, script)
}

/// [`sh`] with a limit on each attempt ([`nanosb_within`]).
pub fn sh_within(limit: Duration, name: &str, script: &str) -> Run {
    sh_by(|args| nanosb_within(limit, args), name, script)
}

fn sh_by(run: impl Fn(&[&str]) -> Run, name: &str, script: &str) -> Run {
    let deadline = Instant::now() + Duration::from_secs(90);
    loop {
        let r = run(&["exec", name, "--", "sh", "-c", script]);
        let not_ready = r.code != 0
            && (r.err.contains("not running")
                || r.err.contains("exec channel")
                || r.err.contains("not ready")
                || r.err.contains("connect"));
        if !not_ready || Instant::now() > deadline {
            return r;
        }
        std::thread::sleep(Duration::from_millis(500));
    }
}

/// Poll `f` until it returns `Some`, or panic with `what` after `secs`.
#[track_caller]
pub fn wait_for<T>(secs: u64, what: &str, mut f: impl FnMut() -> Option<T>) -> T {
    let deadline = Instant::now() + Duration::from_secs(secs);
    loop {
        if let Some(v) = f() {
            return v;
        }
        assert!(Instant::now() < deadline, "timed out after {secs}s: {what}");
        std::thread::sleep(Duration::from_millis(300));
    }
}

/// The `nanosb --format json ps -a` row of a sandbox.
pub fn ps_row(name: &str) -> Option<serde_json::Value> {
    let r = nanosb(&["--format", "json", "ps", "-a"]).ok();
    r.json()
        .as_array()
        .unwrap()
        .iter()
        .find(|v| v["name"] == name)
        .cloned()
}

/// Wait until `ps -a` reports `status` for `name`; returns the row.
#[track_caller]
pub fn wait_status(name: &str, status: &str, secs: u64) -> serde_json::Value {
    wait_for(secs, &format!("{name} to be {status}"), || {
        ps_row(name).filter(|r| r["status"] == status)
    })
}

/// Force-removes sandboxes on drop (also when an assertion fails).
pub struct Cleanup(pub Vec<String>);

impl Drop for Cleanup {
    fn drop(&mut self) {
        for n in &self.0 {
            let _ = cmd(&["rm", "-f", n]).stdin(Stdio::null()).output();
        }
    }
}

/// Kill a child process on drop.
pub struct KillOnDrop(pub Child);

impl Drop for KillOnDrop {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// Read a child's stdout on a thread into a shared buffer.
pub fn capture(child: &mut Child) -> std::sync::Arc<std::sync::Mutex<String>> {
    use std::io::Read;
    let buf = std::sync::Arc::new(std::sync::Mutex::new(String::new()));
    let mut out = child.stdout.take().unwrap();
    let b = buf.clone();
    std::thread::spawn(move || {
        let mut chunk = [0u8; 4096];
        while let Ok(n) = out.read(&mut chunk) {
            if n == 0 {
                break;
            }
            b.lock()
                .unwrap()
                .push_str(&String::from_utf8_lossy(&chunk[..n]));
        }
    });
    buf
}

/// The image the suites boot (small; has busybox).
pub fn image() -> String {
    let image = std::env::var("NANOSB_TEST_IMAGE").unwrap_or_else(|_| "alpine:3.19".into());
    images::pull_once(&image, |i| {
        let r = nanosb(&["pull", i]);
        (r.code == 0).then_some(()).ok_or(r.out + &r.err)
    });
    image
}

/// Write a file, creating its parent directory.
pub fn write(path: &Path, text: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

/// A YAML single-quoted scalar.
pub fn yq(s: &str) -> String {
    format!("'{}'", s.replace('\'', "''"))
}
