//! An installation of an old release, with what its user has in it, and this
//! version installed over it: nothing of the user's is lost.
//!
//! One test for each old release (v0.3.0: macOS and Linux; v0.4.0-rc5: also
//! Windows). It installs the published files of that release into a home of its
//! own, makes with the OLD programs what a user would have (sandboxes that run
//! and that are stopped, of `nanosb run`, `nanosb apply`, an SDK and the TUI,
//! with volumes, env, a snapshot, a fork and a session; from rc5 also one of the
//! desktop app), puts the NEW programs over the old ones as the installer does,
//! and goes through the table of cases with them. Every case is run; the test
//! fails at the end and names those that did (`FAIL <release>: <case>`).
//!
//!   cargo build -p nanosb-cli --bins   (macOS: codesign both, runtime/entitlements.plist)
//!   NANOSB_HOME=<home> NANOSB_CLI=<nanosb> NANOSB_RUNTIME_BIN=<nanosb-runtime> \
//!     cargo test -p nanosb-client --test upgrade_live -- --ignored --nocapture --test-threads=1
//!
//! - `NANOSB_RUNTIME_BIN`, `NANOSB_CLI` (default: `nanosb` beside it): the new
//!   version. `NANOSB_HOME` has the rest of it: `bin/gvproxy`, `libs/` and
//!   `guest-bin/exec-agent`; on Windows `NANOSB_DEPS_DIR` (default: beside the
//!   runtime) has the support files and `exec-agent`. They are only read.
//! - `NANOSB_UPGRADE_CACHE`: where the old releases' files are kept between runs
//!   (default: `nanosb-upgrade-cache` in the temp folder). A missing one is
//!   downloaded from GitHub; each is checked against its published sha256.
//! - `NANOSB_TEST_IMAGE` (Windows: `NANOSB_GIT_TEST_IMAGE`, an image with git).
//! - `NANOSB_UPGRADE_KEEP=1` leaves the home of a run for a look at it.
//!
//! Needs git, curl and tar, the network, KVM / Hypervisor.framework / WHP, 6 GB
//! of free memory and 3 GB of disk. `HOME` (Windows: `NANOSB_HOME`) is a folder
//! of the test, so the user's own `~/.nanosandbox` is never touched, and only
//! what runs from that folder is ended.

#[cfg(windows)]
mod win_conpty;

mod upgrade;

use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;
use std::time::Duration;

use nanosb_client::connection::Connection;
use nanosb_client::{Sandbox, SandboxClient};
use nanosb_protocol::{HelloRequest, MountSpec, Request, SandboxSpec, VolumeSpec};
use serde_json::{json, Value};

#[cfg(unix)]
use upgrade::pty::Pty;
use upgrade::*;
#[cfg(windows)]
use win_conpty::ConPty as Pty;

/// The home is this process's `HOME`, so one upgrade at a time.
static ONE: Mutex<()> = Mutex::new(());

#[test]
#[ignore = "boots microVMs with a published release and this version"]
#[cfg(not(windows))]
fn from_v0_3_0() {
    upgrade_from(Old::V030);
}

#[test]
#[ignore = "boots microVMs with a published release and this version"]
fn from_v0_4_0_rc5() {
    upgrade_from(Old::V040Rc5);
}

/// v0.3.0 with a `NANOSB_HOME` of the user's: it had its sessions, clones and
/// projects in `~/.nanosandbox` all the same.
#[test]
#[ignore = "boots a microVM with a published release"]
#[cfg(not(windows))]
fn from_v0_3_0_with_a_home_of_its_own() {
    let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
    let _ = config();
    let m = Machine::with_home(Old::V030, true);
    m.old.install(&m.home);
    // On Linux v0.3.0 looks for its libraries in `~/.nanosandbox/libs` only.
    let user = m.clones.parent().unwrap().to_path_buf();
    m.old.install(&user);
    pull(&m);
    let session = m.root.join("session");
    project(&session);
    let tui = open_tui(&m, "tui-quit", &session, &[]);
    tui_up(&m, &tui, "tui-quit").unwrap();
    let clone = clone_of(&m, &session);
    quit(&tui).unwrap();
    drop(tui);
    run_and_leave(&m, "run-on");
    // Settings of the user's, and a second home, `~/.nanosandbox`, with a sandbox that
    // works in the session's clone.
    let defaults = "claude:\n  cpus: 1\n  memory_mb: 640\n";
    std::fs::write(user.join("agent_defaults.yaml"), defaults).unwrap();
    if !down_after_quit(&m, "tui-quit") {
        m.stop("tui-quit").unwrap();
    }
    let aside = m.root.join("tui-quit");
    let its = m.sandbox_dir("tui-quit");
    let cp = [OsStr::new("-Rp"), its.as_os_str(), aside.as_os_str()];
    run(&mut command(Path::new("/bin/cp"), &cp), 60)
        .ok()
        .unwrap();
    std::fs::write(clone.join("unsaved.txt"), WORD).unwrap();
    let helper = m.helper_of(&user);
    let mut theirs = spec("theirs");
    theirs.mounts.push(share(&clone, "/work"));
    let theirs = helper.client().create(theirs).unwrap();
    let hash = clone.parent().unwrap().file_name().unwrap();
    let kept = [&clone, &user.join("sessions").join(hash)].map(|dir| (dir.clone(), files_of(dir)));

    // Without what the sandbox there writes itself.
    let its_own = [Path::new("sandboxes/theirs"), Path::new("bundles")];
    let its_own = [&its_own[..], &[clone.strip_prefix(&user).unwrap()]].concat();

    // Its guest is up, and not only its VM's process.
    m.sh("run-on", "cat /etc/passwd").unwrap();

    let mut cases = Cases::new("v0.3.0 with NANOSB_HOME");
    install_new(&m, &mut cases);
    // The installer puts its own there, where the user has none.
    let installed = include_str!("../../../config/agent_defaults.yaml");
    std::fs::write(m.home.join("agent_defaults.yaml"), installed).unwrap();
    cases.case(
        "a prune without the NANOSB_HOME leaves what runs its root",
        || {
            // v0.3.0 had it in `~/.nanosandbox` all the same.
            let bundles = m.clones.with_file_name("bundles");
            let old = std::time::SystemTime::now() - Duration::from_secs(2 * 3600);
            for bundle in std::fs::read_dir(bundles).unwrap() {
                let bundle = bundle.unwrap().path();
                filetime::set_file_mtime(bundle, old.into()).map_err(|e| e.to_string())?;
            }
            let mut prune = m.nanosb_command(&["cache", "prune"]);
            run(prune.env_remove("NANOSB_HOME"), 60).ok()?;
            m.sh("run-on", "cat /etc/passwd").map(drop)
        },
    );
    let _ = m.stop("run-on");
    session_is_listed(&m, &session, &mut cases);
    let id = clone.file_name().unwrap().to_str().unwrap();
    let folder = session.to_str().unwrap();
    for args in [
        &["cleanup", "--project", folder, "--dry-run"][..],
        &["gc", "--dry-run"],
    ] {
        cases.case(&format!("{} leaves the session's clone", args[0]), || {
            let said = m.nanosb(args).ok()?;
            let named = said
                .lines()
                .any(|l| l.starts_with("Would") && l.contains(id));
            check(!named, || said)
        });
    }
    let there = |file: &str, want: &str| {
        let got = std::fs::read_to_string(clone.join(file)).map_err(|e| format!("{file}: {e}"))?;
        check(got == want, || format!("{file}: {got}"))
    };
    let before = home_of(&user, &its_own);
    // `run-on` was the last sandbox of this home, so these look at the clones.
    for args in [&["gc"][..], &["cleanup", "--project", folder]] {
        cases.case(
            &format!("{} leaves the clone where the other home works", args[0]),
            || {
                let said = match args[0] {
                    "gc" => gc(&m)?,
                    _ => m.nanosb(args).ok()?,
                };
                there("unsaved.txt", WORD).map_err(|e| format!("{e}\n{said}"))?;
                check(said.contains("env -u NANOSB_HOME nanosb"), || said)?;
                shell(&theirs, "echo later > /work/later.txt && sync")?;
                there("later.txt", "later\n")
            },
        );
    }
    let sessions_here = m.home.join("sessions");
    cases.case(
        "the session is not resumed while the other home works in it",
        || {
            let tui = resume(&m, &session);
            let code = within(60, || tui.exit_code().ok_or_else(|| tui.screen()))?;
            let text: String = tui.screen().split_whitespace().collect();
            check(code != 0 && text.contains("'theirs'"), || {
                format!("exit {code}:\n{}", tui.screen())
            })?;
            check(!sessions_here.exists(), || "a copy was left".into())
        },
    );
    cases.case("the other home's sandbox went on all the time", || {
        let said = shell(
            &theirs,
            "cat /work/unsaved.txt && rm /work/later.txt && sync",
        )?;
        check(said == WORD, || said)?;
        told(theirs.stop(false))?;
        is_down(&user.join("sandboxes").join("theirs"))
    });
    cases.case(
        "nothing else in the other home was changed meanwhile",
        || same_home(&before, &home_of(&user, &its_own)),
    );
    drop(helper);
    let mut tui = None;
    let own = m.home.join("clones").join(hash).join(id);
    // v0.3.0's own sandbox of the session runs again, with its old supervisor.
    // (The gc above took its folder, as that of each stopped sandbox.)
    std::fs::rename(&aside, m.sandbox_dir("tui-quit")).unwrap();
    let old = user.join("bin").join("nanosb");
    let args = ["restart", "--allow-no-env", "tui-quit"];
    let said = run(command(&old, &args).current_dir(&m.root), 330);
    eprintln!("started by v0.3.0: {}", said.all());
    // (v0.3.0 writes an image's manifest anew at each start, and its bundle goes with it.)
    let while_old_runs = [Path::new("bundles")];
    let before = home_of(&user, &while_old_runs);
    let ran = m.pid("tui-quit");
    cases.case(
        "a resume joins the session's sandbox that still runs",
        || {
            check(ran.is_some(), || m.state("tui-quit").to_string())?;
            let tui = resume(&m, &session);
            // Where that works, and that it is not the clone.
            let text = |tui: &Pty| -> String {
                let screen = tui.screen();
                screen.chars().filter(char::is_ascii_alphanumeric).collect()
            };
            within(60, || {
                let text = text(&tui);
                let said = text.contains("stillworksintheprojectsownfolder");
                check(said && !text.contains("goesoninacopy"), || tui.screen())
            })?;
            check(m.pid("tui-quit") == ran, || m.state("tui-quit").to_string())?;
            // It is in the project, as before.
            m.sh("tui-quit", "test -f /home/developer/a.txt")?;
            check(session.join("a.txt").exists(), String::new)?;
            quit(&tui)?;
            is_down(&m.sandbox_dir("tui-quit"))
        },
    );
    cases.case("the session is resumed in a copy", || {
        let tui = tui.insert(resume(&m, &session));
        tui_up(&m, tui, "tui-quit")?;
        let dir = in_guest(&m, "tui-quit")?;
        let said = m.sh("tui-quit", &format!("cat '{dir}/unsaved.txt'"))?;
        check(said == WORD, || said)?;
        let write = format!("printf '%s' \"{WORD}\" > '{dir}/resumed.txt' && sync");
        m.sh("tui-quit", &write)?;
        check(own.join("resumed.txt").exists(), || {
            format!("it does not work in {}", own.display())
        })
    });
    cases.case("the resumed session is saved in this home", || {
        quit(tui.as_ref().ok_or("it was not resumed")?)?;
        check(sessions_here.join(hash).exists(), || {
            "there is no session in it".into()
        })?;
        safe(&session, &own, "resumed.txt")
    });
    drop(tui);
    cases.case("/destroy ends it here, and saves its work", || {
        let tui = resume(&m, &session);
        tui_up(&m, &tui, "tui-quit")?;
        leave(&tui, "/destroy")?;
        check(!own.exists(), || "its clone is left".into())?;
        for file in ["unsaved.txt", "resumed.txt"] {
            let got = saved(&session, file)?;
            check(got == WORD, || format!("{file}: {got}"))?;
        }
        let args = ["--format", "json", "sessions", "--project", folder];
        let said = m.nanosb(&args).ok()?;
        let rows: Value = serde_json::from_str(&said).map_err(|e| e.to_string())?;
        check(rows["sessions"] == json!([]), || said)
    });
    cases.case("gc and cleanup with nothing running leave it too", || {
        gc(&m)?;
        m.nanosb(&["cleanup", "--project", folder]).ok().map(drop)
    });
    cases.case("nothing in the other home was changed", || {
        for (dir, was) in &kept {
            let is = files_of(dir);
            check(is == *was, || format!("{}: {:?}", dir.display(), is.keys()))?;
        }
        same_home(&before, &home_of(&user, &while_old_runs))
    });
    cases.case("the user's settings are used", || {
        let dir = m.root.join("set");
        std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        let manifest = format!(
            "sandboxes:\n  yml-set:\n    image: {}\n    type: claude\n    prompt: work\n",
            config().image
        );
        std::fs::write(dir.join("sandbox.yml"), manifest).map_err(|e| e.to_string())?;
        // (There is no `claude` in the image: what its start comes to is not asked.)
        let said = m.nanosb_in(&dir, &["apply"]);
        let made = std::fs::read(m.sandbox_dir("yml-set").join("config.json"));
        let made = made.map_err(|e| format!("{e}: {}", said.all()))?;
        let made: Value = serde_json::from_slice(&made).map_err(|e| e.to_string())?;
        check(made["cpus"] == 1 && made["memory_mb"] == 640, || {
            made.to_string()
        })
    });
    cases.finish();
}

/// Everything below `dir` but `without`: what it is, its size, when it was written, and
/// what a small file has in it.
#[cfg(not(windows))]
fn home_of(dir: &Path, without: &[&Path]) -> std::collections::BTreeMap<PathBuf, String> {
    let mut found = std::collections::BTreeMap::new();
    let mut dirs = vec![dir.to_path_buf()];
    while let Some(at) = dirs.pop() {
        for entry in std::fs::read_dir(&at).unwrap().flatten() {
            let (path, meta) = (entry.path(), entry.metadata().unwrap());
            let below = path.strip_prefix(dir).unwrap().to_path_buf();
            if without.contains(&&*below) {
                continue;
            }
            let mut what = format!("{:?}", meta.file_type());
            if meta.is_dir() {
                dirs.push(path);
                // (That something came or went in one is seen by that itself.)
            } else {
                what += &format!(" {} {:?}", meta.len(), meta.modified().unwrap());
                if meta.is_file() && meta.len() < 64 << 10 {
                    let mut hash = std::hash::DefaultHasher::new();
                    // (Some of an image's can't be read by the user.)
                    std::hash::Hash::hash(&std::fs::read(&path).ok(), &mut hash);
                    what += &format!(" {:x}", std::hash::Hasher::finish(&hash));
                }
            }
            found.insert(below, what);
        }
    }
    found
}

#[cfg(not(windows))]
fn same_home(
    was: &std::collections::BTreeMap<PathBuf, String>,
    is: &std::collections::BTreeMap<PathBuf, String>,
) -> Result<(), String> {
    let mut paths = was.keys().chain(is.keys());
    let changed = paths.find(|path| was.get(*path) != is.get(*path));
    changed.map_or(Ok(()), |path| {
        let path_is = (was.get(path), is.get(path));
        Err(format!("{} was, is: {path_is:?}", path.display()))
    })
}

/// Every file below `dir`, with what is in it.
#[cfg(not(windows))]
fn files_of(dir: &Path) -> std::collections::BTreeMap<PathBuf, Vec<u8>> {
    let mut found = std::collections::BTreeMap::new();
    for entry in std::fs::read_dir(dir).unwrap().flatten() {
        let path = entry.path();
        match entry.file_type().unwrap() {
            kind if kind.is_dir() => found.extend(files_of(&path)),
            kind if kind.is_file() => {
                let bytes = std::fs::read(&path).unwrap();
                found.insert(path, bytes);
            }
            _ => {}
        }
    }
    found
}

/// The bytes of the longest socket path that rc5 has on Windows with this `home`. (With
/// `C:\Users\<name>\.nanosandbox` a name of up to 15 fits: with a longer one, rc5 never
/// started a sandbox, and there is nothing to upgrade.)
fn longest_socket_of_rc5(home: &Path) -> usize {
    let id = "00000000-0000-0000-0000-000000000000";
    let below = format!("\\bundles\\{id}\\run\\net\\gvproxy-api.sock");
    home.as_os_str().len() + below.len()
}

#[test]
fn rc5_starts_on_windows_with_a_user_name_of_up_to_15() {
    let of = |name: &str| {
        let home = format!("C:\\Users\\{name}\\.nanosandbox");
        longest_socket_of_rc5(Path::new(&home))
    };
    assert_eq!(of(&"n".repeat(15)), 107);
    assert_eq!(
        of("runner") + r"\AppData\Local\Temp\nsbup4160-0\u".len(),
        131
    );
}

/// The user's machine.
struct Machine {
    old: Old,
    root: PathBuf,
    /// The nanosandbox home.
    home: PathBuf,
    /// Where the old version kept project clones and sessions.
    clones: PathBuf,
    /// The sandboxes that the old version could not make: nothing is waited for.
    unprepared: Mutex<Vec<&'static str>>,
}

impl Machine {
    /// `Err`, at once, for a sandbox that is not prepared.
    fn there(&self, name: &str) -> Result<(), String> {
        let missing = self.unprepared.lock().unwrap().contains(&name);
        check(!missing, || format!("'{name}' is not prepared"))
    }

    /// [`Cases::prepared`] for `names`.
    fn prepared<T>(
        &self,
        cases: &mut Cases,
        names: &[&'static str],
        what: &str,
        f: impl FnOnce() -> T,
    ) -> Option<T> {
        let made = cases.prepared(what, f);
        if made.is_none() {
            self.unprepared.lock().unwrap().extend(names);
        }
        made
    }

    fn new(old: Old) -> Self {
        Self::with_home(old, false)
    }

    /// With `NANOSB_HOME` set by the user when it is `custom`.
    fn with_home(old: Old, custom: bool) -> Self {
        let config = config();
        static N: AtomicUsize = AtomicUsize::new(0);
        let n = N.fetch_add(1, Ordering::SeqCst);
        // Short: a socket's path has to fit a `sockaddr_un`.
        let root = if cfg!(windows) {
            // (A normal user may make folders there. `%TEMP%` is far too long.)
            let drive = std::env::var("SystemDrive").unwrap();
            PathBuf::from(format!("{drive}\\nsu{}-{n}", std::process::id()))
        } else {
            let tmp = PathBuf::from("/tmp").canonicalize().unwrap();
            tmp.join(format!("nsbup{}-{n}", std::process::id()))
        };
        let user = root.join("u");
        std::fs::create_dir_all(root.join("docker")).unwrap();
        std::fs::create_dir_all(&user).unwrap();
        // No credentials of the user's.
        std::fs::write(root.join("docker").join("config.json"), "{}").unwrap();
        for (name, _) in std::env::vars_os() {
            if name.to_string_lossy().starts_with("NANOSB_") {
                std::env::remove_var(name);
            }
        }
        std::env::set_var("DOCKER_CONFIG", root.join("docker"));
        // As most users have it: no NANOSB_HOME. (Windows asks the system for the
        // user's folder, whatever the environment says.)
        std::env::set_var("HOME", &user);
        let default = user.join(".nanosandbox");
        let home = if custom {
            root.join("n")
        } else {
            default.clone()
        };
        if custom || cfg!(windows) {
            std::env::set_var("NANOSB_HOME", &home);
        }
        eprintln!("home: {} (image {})", home.display(), config.image);
        if cfg!(windows) && old == Old::V040Rc5 {
            let longest = longest_socket_of_rc5(&home);
            assert!(
                longest <= 107,
                "rc5 starts no sandbox in {}: its longest socket path has {longest} bytes there, and Windows allows 107",
                home.display()
            );
        }
        // v0.3.0 kept them under the user's folder even with a NANOSB_HOME.
        let clones = match old {
            Old::V030 => default.join("clones"),
            Old::V040Rc5 => home.join("clones"),
        };
        Self {
            old,
            root,
            home,
            clones,
            unprepared: Mutex::new(Vec::new()),
        }
    }

    fn nanosb(&self, args: &[&str]) -> Said {
        self.nanosb_in(&self.root, args)
    }

    fn nanosb_in(&self, cwd: &Path, args: &[&str]) -> Said {
        run(self.nanosb_command(args).current_dir(cwd), 330)
    }

    fn nanosb_command(&self, args: &[&str]) -> std::process::Command {
        command(&self.home.join("bin").join(format!("nanosb{EXE}")), args)
    }

    fn sandbox_dir(&self, name: &str) -> PathBuf {
        self.home.join("sandboxes").join(name)
    }

    fn state(&self, name: &str) -> Value {
        std::fs::read(self.sandbox_dir(name).join("state.json"))
            .ok()
            .and_then(|raw| serde_json::from_slice(&raw).ok())
            .unwrap_or_default()
    }

    /// The VM process of a running sandbox.
    fn pid(&self, name: &str) -> Option<i64> {
        let state = self.state(name);
        (state["state"] == "running" && state["sandbox_name"] == name)
            .then(|| state["pid"].as_i64())
            .flatten()
    }

    /// `name`'s row of `nanosb ps -a`: its status.
    fn status(&self, name: &str) -> Result<String, String> {
        let said = self.nanosb(&["--format", "json", "ps", "-a"]).ok()?;
        let rows: Value = serde_json::from_str(&said).map_err(|e| format!("{e}: {said}"))?;
        rows.as_array()
            .into_iter()
            .flatten()
            .find(|row| row["name"] == name)
            .and_then(|row| row["status"].as_str())
            .map(str::to_lowercase)
            .ok_or_else(|| format!("'{name}' is not listed: {said}"))
    }

    /// `sh -c script` in the sandbox, tried again while its start goes on, and when the
    /// end of what it said is lost: the guest agent of v0.3.0, which a new version can't
    /// change while the sandbox runs, now and then says that a short command has ended
    /// before it has sent all of its output. So the script marks its end.
    fn sh(&self, name: &str, script: &str) -> Result<String, String> {
        const END: &str = "#end#";
        let marked = format!(
            "(\n{script}\n)\ncode=$?; printf '%s' '{END}'; printf '%s' '{END}' >&2; exit $code"
        );
        self.there(name)?;
        let mut last = Err(String::new());
        let _ = within(30, || {
            let mut said = self.nanosb(&["exec", name, "--", "sh", "-c", &marked]);
            // (`Error:` is nanosb's; what the script did is not tried again.)
            let not_yet = said.code != Some(0) && said.err.contains("Error:");
            let whole = said.out.ends_with(END) && said.err.contains(END);
            if !not_yet && !whole {
                eprintln!("{name}: the end is lost, once more: {said:?}");
            }
            said.out = said.out.replace(END, "");
            said.err = said.err.replace(END, "");
            last = match whole || not_yet {
                true => said.ok(),
                false => Err(format!("its guest loses what it says: {said:?}")),
            };
            check(!not_yet && whole, String::new)
        });
        last
    }

    fn stop(&self, name: &str) -> Result<(), String> {
        self.there(name)?;
        self.nanosb(&["stop", name]).ok()?;
        let status = self.status(name)?;
        check(status.starts_with("stopped"), || {
            format!("'{name}' is {status} after its stop")
        })
    }

    /// `command` as the user types it into a shell, with the installed `nanosb`.
    #[cfg(not(windows))]
    fn typed(&self, line: &str) -> Result<String, String> {
        let path = std::env::var("PATH").unwrap();
        let bin = self.home.join("bin");
        let mut sh = command(Path::new("/bin/sh"), &["-c", line]);
        sh.env("PATH", format!("{}:{path}", bin.display()));
        run(sh.current_dir(&self.root), 120).ok()
    }

    /// (No restart is refused there.)
    #[cfg(windows)]
    fn typed(&self, line: &str) -> Result<String, String> {
        Err(format!("not run on Windows: {line}"))
    }

    /// Starts a helper of the installed version.
    fn helper(&self) -> Helper {
        self.helper_of(&self.home)
    }

    /// The one that is installed in `home`, for the sandboxes there.
    fn helper_of(&self, home: &Path) -> Helper {
        static N: AtomicUsize = AtomicUsize::new(0);
        let n = N.fetch_add(1, Ordering::SeqCst);
        let socket = self.root.join(format!("h{n}.sock"));
        let bin = home.join("bin").join(format!("nanosb-runtime{EXE}"));
        let args = [
            OsStr::new("serve"),
            OsStr::new("--socket"),
            socket.as_os_str(),
        ];
        let mut program = command(&bin, &args);
        if home != self.home {
            program.env("NANOSB_HOME", home);
        }
        let program = Recorded::start(program.current_dir(&self.root));
        let helper = Helper { program, socket };
        within(30, || {
            SandboxClient::connect(&helper.socket).map_err(|e| e.to_string())
        })
        .unwrap_or_else(|why| panic!("the helper: {why} {:?}", helper.program.said(None)));
        helper
    }
}

impl Drop for Machine {
    fn drop(&mut self) {
        let names = std::fs::read_dir(self.home.join("sandboxes"));
        for dir in names.into_iter().flatten().flatten() {
            let name = dir.file_name().into_string().unwrap();
            let args = ["rm", "-f", "--discard-unsaved", &name];
            // Only what can still run: an old release has no `--discard-unsaved`.
            if self.pid(&name).is_some() {
                run(&mut self.nanosb_command(&args), 90);
            }
        }
        end_all_of(&self.root);
        if config().keep {
            eprintln!("kept: {}", self.root.display());
            return;
        }
        if cfg!(unix) {
            // Folders of an image can be read-only.
            let _ = command(Path::new("chmod"), &["-R", "u+rwX"])
                .arg(&self.root)
                .output();
        }
        if let Err(e) = std::fs::remove_dir_all(&self.root) {
            eprintln!("left: {}: {e}", self.root.display());
        }
    }
}

/// `nanosb-runtime serve`, as an SDK starts it.
struct Helper {
    program: Recorded,
    socket: PathBuf,
}

impl Helper {
    fn client(&self) -> SandboxClient {
        SandboxClient::connect(&self.socket)
            .expect("the helper")
            .with_timeout(Duration::from_secs(330))
    }

    /// One request as the client of `version` puts it on the wire.
    fn ask_as(&self, version: &str, request: Value) -> Result<Value, String> {
        let mut to = Connection::dial_with_timeout(&self.socket, Duration::from_secs(330))
            .map_err(|e| e.to_string())?;
        // Word for word: no field that they did not have.
        let hello: HelloRequest = serde_json::from_value(json!({
            "client": "nanosb-client", "sdk_version": version,
            "protocol_min": "1.0.0", "protocol_max": "1.0.0",
        }))
        .unwrap();
        let mut ask = |request: Request| {
            to.send(&request).map_err(|e| e.to_string())?;
            let answer = to.next_response().map_err(|e| e.to_string())?;
            serde_json::to_value(answer).map_err(|e| e.to_string())
        };
        let agreed = ask(Request::Hello(hello))?;
        if request["type"] == "hello" {
            return Ok(agreed);
        }
        ask(serde_json::from_value(request).map_err(|e| e.to_string())?)
    }
}

impl Drop for Helper {
    fn drop(&mut self) {
        let _ = self.program.child.kill();
        let _ = self.program.child.wait();
    }
}

/// Text of a client error.
fn told<T>(result: nanosb_client::Result<T>) -> Result<T, String> {
    result.map_err(|e| e.to_string())
}

/// Waits until the state of the sandbox in `dir` says that it is over. (The answers of
/// v0.3.0 say so earlier.)
fn is_down(dir: &Path) -> Result<(), String> {
    within(60, || {
        let state = std::fs::read(dir.join("state.json")).map_err(|e| e.to_string())?;
        let state: Value = serde_json::from_slice(&state).map_err(|e| e.to_string())?;
        check(state["state"] == "stopped", || state.to_string())
    })
}

/// `sh -c script` through the protocol.
fn shell(sandbox: &Sandbox, script: &str) -> Result<String, String> {
    let said = told(sandbox.shell(script))?;
    check(said.exit_code == 0, || format!("{script}: {said:?}"))?;
    Ok(said.stdout)
}

fn spec(name: &str) -> SandboxSpec {
    let mut spec = SandboxSpec::new(&config().image);
    spec.name = Some(name.to_string());
    spec.cpus = Some(1);
    spec.memory_mb = Some(512);
    spec.timeout_secs = Some(0);
    spec
}

fn share(host: &Path, guest: &str) -> MountSpec {
    serde_json::from_value(json!({ "host_path": host, "guest_path": guest })).unwrap()
}

/// A repository with one commit, `a.txt`.
fn project(at: &Path) {
    std::fs::create_dir_all(at).unwrap();
    git(at, &["init", "-q", "-b", "main"]).unwrap();
    std::fs::write(at.join("a.txt"), "the user's\n").unwrap();
    git(at, &["add", "-A"]).unwrap();
    git(at, &["commit", "-q", "-m", "one"]).unwrap();
}

/// Everything saved in the project's repository, in any ref: `file`'s content.
fn saved(project: &Path, file: &str) -> Result<String, String> {
    let refs = git(project, &["for-each-ref", "--format=%(refname)"])?;
    refs.lines()
        .find_map(|name| git(project, &["show", &format!("{name}:{file}")]).ok())
        .ok_or_else(|| format!("no ref has {file}: {refs}"))
}

/// `file` with [`WORD`] is in the clone, in the project's folder or saved in its
/// repository. (v0.3.0 made a clone and had the TUI's sandbox work in the project's
/// folder all the same; rc5 on Windows had it work on its own disk, which a stop
/// saves.)
fn safe(project: &Path, clone: &Path, file: &str) -> Result<(), String> {
    let text = [clone, project]
        .iter()
        .find_map(|dir| std::fs::read_to_string(dir.join(file)).ok());
    let text = match text {
        Some(text) => text,
        None => saved(project, file).map_err(|no| {
            let (project, clone) = (project.display(), clone.display());
            format!("{file} is not in {clone}, nor in {project}, and {no}")
        })?,
    };
    check(text == WORD, || format!("{file}: {text}"))
}

/// The sandboxes with the label `team=blue`, as a helper says.
fn blue(client: &SandboxClient) -> Result<Vec<String>, String> {
    let found = told(client.list_with_label("team=blue", true))?;
    let mut names: Vec<_> = found.into_iter().map(|s| s.name).collect();
    names.sort();
    Ok(names)
}

/// What the old version left, and the user expects to find.
struct Before {
    /// The sandboxes that run, with their VM's process.
    running: Vec<(&'static str, i64)>,
    /// What `yml-on` saw, and `yml-rel` where it worked.
    yml_on: String,
    yml_rel: Option<String>,
    /// What its helper said of a label.
    blue: Vec<String>,
    /// What its `nanosb ps -a` said of each.
    listed: Vec<(&'static str, String)>,
    /// The clone the TUI's session names, and the one of a TUI that was cut off.
    session_clone: PathBuf,
    /// Its sandbox went on after /quit, and wrote `after-quit.txt`.
    after_quit: bool,
    lost_clone: PathBuf,
    /// The desktop app's (rc5).
    desktop_clone: Option<PathBuf>,
}

/// (Goes through shells: no quotes in it.)
const WORD: &str = "words that the user wrote";

fn upgrade_from(old: Old) {
    let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
    let _ = config();
    let m = Machine::new(old);
    old.install(&m.home);
    let mut cases = Cases::new(old.tag());
    let before = prepare(&m, &mut cases);

    install_new(&m, &mut cases);
    what_is_there(&m, &before, &mut cases);
    what_runs_goes_on(&m, &before, &mut cases);
    apply_again(&m, &before, &mut cases);
    clients_of_both_versions(&m, &mut cases);
    stops_and_starts(&m, &before, &mut cases);
    snapshots(&m, &mut cases);
    sessions(&m, &before, &mut cases);
    clean_up(&m, &before, &mut cases);
    cases.finish();
}

// ---- With the old programs -------------------------------------------------

/// The project of a manifest, its data folder, and the manifest's text.
struct App {
    dir: PathBuf,
    manifest: PathBuf,
}

/// The sandboxes of `nanosb apply`: `yml-on` is left running, `yml-off` and
/// `yml-old` are stopped. The project of `yml-rel` is a relative path, which no
/// old version could give to a VM on macOS: it was applied and never worked there. On
/// Linux it runs as `yml-on` does, in the folder of its apply.
fn app(m: &Machine) -> App {
    let dir = m.root.join("app");
    App {
        manifest: dir.join("sandbox.yml"),
        dir,
    }
}

const APPLIED: [&str; 4] = ["yml-on", "yml-off", "yml-old", "yml-rel"];

/// Where the manifest mounts a sandbox's project. On macOS and Linux `nanosb
/// apply` gives a sandbox no exec channel, so its agent says what it sees: a
/// `claude` in the project, which has to be on the `PATH`. (v0.3.0 mounted only
/// the project then, not `mounts:`.)
const AT: &str = if cfg!(windows) {
    "/work"
} else {
    "/usr/local/bin"
};

/// What a sandbox of the manifest sees of its project, its data folder and its env.
fn look() -> String {
    format!("cat {AT}/a.txt /data/host.txt; echo; echo \"env: $YML_WORD\"")
}

fn write_app(m: &Machine) {
    let app = app(m);
    let data = app.dir.join("data");
    std::fs::create_dir_all(&data).unwrap();
    std::fs::write(data.join("host.txt"), WORD).unwrap();
    let agent = "    type: claude\n    prompt: work\n    run_as_root: true\n";
    let agent = if cfg!(windows) { "" } else { agent };
    let mut manifest = String::from("sandboxes:\n");
    for name in APPLIED {
        let dir = app.dir.join(name);
        project(&dir);
        let claude = dir.join("claude");
        let say = format!("({}) > {AT}/new 2>&1; mv {AT}/new {AT}/seen.txt", look());
        std::fs::write(
            &claude,
            format!("#!/bin/sh\nwhile :; do {say}; sleep 1; done\n"),
        )
        .unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&claude, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        let path = match name {
            "yml-rel" => "./yml-rel".to_string(),
            _ => dir.display().to_string(),
        };
        manifest += &format!(
            "  {name}:\n    image: {}\n    cpus: 1\n    memory: 512\n    timeout: 0\n{agent}    \
             env:\n      YML_WORD: from-the-file\n    project:\n      path: '{path}'\n      \
             mount_point: {AT}\n    mounts:\n      - host: '{}'\n        container: /data\n",
            config().image,
            data.display()
        );
    }
    std::fs::write(&app.manifest, manifest).unwrap();
}

/// What the sandbox `name` of the manifest sees now ([`look`]).
fn seen(m: &Machine, name: &str) -> Result<String, String> {
    m.there(name)?;
    if cfg!(windows) {
        return m.sh(name, &look());
    }
    let seen = app(m).dir.join(name).join("seen.txt");
    let _ = std::fs::remove_file(&seen);
    within(60, || {
        std::fs::read_to_string(&seen).map_err(|e| {
            let log = m.nanosb(&["logs", "--tail", "500", name]);
            format!("{}: {e}; its log: {}", seen.display(), log.all())
        })
    })
}

/// `nanosb run` in a terminal of its own that is closed once the sandbox runs.
fn run_and_leave(m: &Machine, name: &str) {
    let args = [
        "run",
        "--name",
        name,
        "--cpus",
        "1",
        "--memory",
        "512",
        "--timeout",
        "0",
        "--exec",
        "-e",
        "RUN_WORD=from-the-flag",
        &config().image,
        "sh",
        "-c",
        "while :; do echo tick; sleep 2; done",
    ];
    let mut cli = Recorded::start(m.nanosb_command(&args).current_dir(&m.root));
    let up = within(300, || match (m.pid(name), cli.child.try_wait().unwrap()) {
        (Some(_), _) => Ok(Ok(())),
        // It has given up.
        (None, Some(status)) => Ok(Err(format!("{:?}", cli.said(status.code())))),
        (None, None) => Err(format!("{:?} {}", cli.said(None), m.state(name))),
    });
    up.and_then(|up| up)
        .unwrap_or_else(|why| panic!("{name}: {why}"));
    let _ = cli.child.kill();
    let _ = cli.child.wait();
}

/// Opens the TUI on `project` with one sandbox `name` and waits until it runs.
fn open_tui(m: &Machine, name: &str, project: &Path, more: &[&str]) -> Pty {
    let dir = m.root.join(format!("cfg-{name}"));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("sandbox.yml"),
        format!(
            "sandboxes:\n  {name}:\n    image: {}\n    type: claude\n    interactive: true\n    \
             cpus: 1\n    memory: 512\n    timeout: 0\n",
            config().image
        ),
    )
    .unwrap();
    let (dir, project) = (dir.to_str().unwrap(), project.to_str().unwrap());
    let args = [&["--config", dir, "--project", project], more].concat();
    let cwd = m.root.join("cwd");
    std::fs::create_dir_all(&cwd).unwrap();
    let nanosb = m.home.join("bin").join(format!("nanosb{EXE}"));
    Pty::spawn(&nanosb, &args, &cwd, &[], 140, 42)
}

fn tui_up(m: &Machine, tui: &Pty, name: &str) -> Result<(), String> {
    m.there(name)?;
    let up = within(240, || {
        let ended = tui.exit_code();
        let why = || {
            let screen = tui.screen();
            format!("'{name}' does not run (exit {ended:?}); the screen:\n{screen}")
        };
        match m.pid(name) {
            Some(_) => Ok(Ok(())),
            // Nothing comes any more.
            None if ended.is_some() || m.state(name)["state"] == "error" => Ok(Err(why())),
            None => Err(why()),
        }
    });
    up.and_then(|up| up)
}

fn quit(tui: &Pty) -> Result<(), String> {
    leave(tui, "/quit")
}

/// `command`, which ends it, in the TUI's command bar; again when the panel took the
/// keys, as one does whose agent just starts.
fn leave(tui: &Pty, command: &str) -> Result<(), String> {
    let ended = |secs| {
        within(secs, || match tui.exit_code() {
            Some(0) => Ok(()),
            code => Err(format!("exit code {code:?}:\n{}", tui.screen())),
        })
    };
    for _ in 0..6 {
        tui.send(b"\x1b");
        let bar = |secs| {
            within(secs, || {
                check(tui.screen().contains("Tab switch tab"), String::new)
            })
        };
        // Esc goes to the agent while that runs; Ctrl+G is a letter in the bar.
        if bar(3).is_err() {
            tui.send(b"\x07");
            let _ = bar(3);
        }
        tui.send(&[0x7f; 40]); // what is left in the bar
        tui.type_line(command);
        // Before a run of v0.3.0 ends, with files of it, the TUI asks.
        let asks = || tui.screen().contains("End it now? (y/n)");
        let _ = within(5, || {
            check(asks() || tui.exit_code().is_some(), String::new)
        });
        if asks() {
            tui.send(b"y");
        }
        if ended(10).is_ok() || !tui.alternate_screen() {
            break;
        }
    }
    ended(90).map_err(|why| format!("{command}: {why}"))
}

/// The project of the TUI's sandbox `name`, in the guest.
fn in_guest(m: &Machine, name: &str) -> Result<String, String> {
    let find = "for f in /home/developer/a.txt /home/developer/*/a.txt; do \
                [ -f \"$f\" ] && dirname \"$f\" && exit; done; ls -la /home/developer; exit 1";
    m.sh(name, find).map(|dir| dir.trim().to_string())
}

/// Whether the sandbox `name` works in `clone`, as its records say. (The TUI of v0.3.0
/// made one and mounted the project's folder. That of rc5 on Windows planned the clone
/// too, and had its sandbox work on its own disk.)
fn works_in(m: &Machine, name: &str, clone: &Path) -> bool {
    if cfg!(windows) {
        return false;
    }
    let deploy = std::fs::read_to_string(m.sandbox_dir(name).join("deploy.json"));
    let id = clone.file_name().unwrap().to_string_lossy();
    deploy.unwrap().contains(&*id)
}

/// The agent's work in it, which no commit has.
fn work(m: &Machine, name: &str, file: &str) {
    try_work(m, name, file).unwrap();
}

fn try_work(m: &Machine, name: &str, file: &str) -> Result<(), String> {
    let dir = in_guest(m, name)?;
    let write = format!("cd '{dir}' && printf '%s' \"{WORD}\" > {file} && sync");
    m.sh(name, &write).map(drop)
}

/// Whether the sandbox `name` is down after the /quit of its TUI. That of v0.3.0 asks for
/// its end and leaves: the sandbox says `running` until its supervisor has ended the VM
/// and gvproxy, which takes seconds. Nobody starts it again. One that never goes down is a
/// fault of the old version, which is named and is no red of the new one.
fn down_after_quit(m: &Machine, name: &str) -> bool {
    let asked = std::time::Instant::now();
    let down = within(30, || {
        let status = m.status(name)?;
        let ended = status.starts_with("stopped") || status.starts_with("error");
        check(ended, || status)
    });
    let (old, secs) = (m.old.tag(), asked.elapsed().as_secs_f32());
    match &down {
        Ok(()) => eprintln!("{old}: '{name}' was down {secs:.1} s after its TUI had ended"),
        Err(why) => eprintln!("a fault of {old}: /quit left '{name}' running: {why}"),
    }
    down.is_ok()
}

/// The clone that there is of `project`.
fn clone_of(m: &Machine, project: &Path) -> PathBuf {
    let project = project.canonicalize().unwrap();
    let entries = |dir: &Path| {
        let dir = std::fs::read_dir(dir).into_iter().flatten().flatten();
        dir.map(|e| e.path()).filter(|p| p.is_dir())
    };
    let found = entries(&m.clones)
        .flat_map(|dir| entries(&dir))
        .find(|clone| {
            let origin = git(clone, &["remote", "get-url", "origin"]).unwrap_or_default();
            let origin = Path::new(origin.trim_start_matches("file://")).canonicalize();
            origin.is_ok_and(|origin| origin == project)
        });
    let clones = m.clones.display();
    found.unwrap_or_else(|| panic!("no clone of {} in {clones}", project.display()))
}

/// What of it can't be made is a failed case, and so are the cases that need it; the
/// others go on.
fn prepare(m: &Machine, cases: &mut Cases) -> Before {
    pull(m);

    // `nanosb run`.
    let mut made = 0;
    for name in ["run-on", "run-off"] {
        let one = m.prepared(cases, &[name], name, || {
            run_and_leave(m, name);
            m.sh(
                name,
                &format!("cd /root && echo '{WORD}' > kept.txt && touch {name} && sync"),
            )
            .unwrap();
        });
        made += usize::from(one.is_some());
    }
    if made == 0 {
        cases.give_up("not prepared: the old version starts no sandbox here (see above)");
    }
    cases.prepared("run-off is stopped", || m.stop("run-off").unwrap());

    // `nanosb apply`.
    write_app(m);
    let app = app(m);
    let said = m.nanosb_in(&app.dir, &["apply"]);
    eprintln!("apply: {}", said.all()); // what `yml-rel` came to is not asked
    for name in ["yml-on", "yml-off", "yml-old"] {
        m.prepared(cases, &[name], name, || {
            let said = seen(m, name).unwrap();
            assert!(
                said.starts_with("the user's\n") && said.contains("from-the-file"),
                "{said}"
            );
            if cfg!(windows) {
                // rc5: on the sandbox's own disk, not in the project's folder.
                let write = format!("cd {AT} && printf '%s' \"{WORD}\" > {name}.txt && sync");
                m.sh(name, &write).unwrap();
            }
            if name != "yml-on" {
                m.stop(name).unwrap();
            }
        });
    }

    // An SDK: the client of this version with the old helper.
    let helper = m.helper();
    let client = helper.client();
    let sdk = [
        "sdk-on",
        "sdk-off",
        "sdk-again",
        "sdk-src",
        "forked",
        "fork-on",
        "fork-run",
    ];
    m.prepared(cases, &sdk, "the sandboxes of an SDK", || {
        with_an_sdk(m, &client)
    });
    if m.old == Old::V030 {
        cases.case(
            "this client names what the old helper can't do",
            || match client.image_list() {
                Err(e) if e.to_string().contains("images") => Ok(()),
                other => Err(format!("{other:?}")),
            },
        );
    }

    // The TUI: a session that was left with /quit, and a TUI that was cut off
    // while its sandbox had work that no commit has.
    let (session, lost) = (m.root.join("session"), m.root.join("lost"));
    project(&session);
    project(&lost);
    let session_clone = m.prepared(cases, &["tui-quit"], "a session of the TUI", || {
        let tui = open_tui(m, "tui-quit", &session, &[]);
        tui_up(m, &tui, "tui-quit").unwrap();
        let clone = clone_of(m, &session);
        work(m, "tui-quit", "before-quit.txt");
        quit(&tui).unwrap();
        clone
    });
    let lost_clone = m.prepared(cases, &["tui-lost"], "a TUI that is cut off", || {
        let tui = open_tui(m, "tui-lost", &lost, &[]);
        tui_up(m, &tui, "tui-lost").unwrap();
        drop(tui); // its terminal is closed: it ends at once
        let clone = clone_of(m, &lost);
        work(m, "tui-lost", "unsaved.txt");
        clone
    });
    // One that was left running has an agent that goes on.
    let left = session_clone.is_some() && !down_after_quit(m, "tui-quit");
    let after_quit = left && {
        let done = try_work(m, "tui-quit", "after-quit.txt");
        if let Err(why) = &done {
            eprintln!("a fault of {}: no work after /quit: {why}", m.old.tag());
        }
        done.is_ok()
    };

    // On Windows rc5's app worked on the sandbox's own disk, as the TUI above.
    let desktop_clone = (m.old == Old::V040Rc5 && !cfg!(windows))
        .then(|| {
            m.prepared(cases, &["desk"], "a sandbox of the desktop app", || {
                desktop(m, &client)
            })
        })
        .flatten();

    let there = ALL.iter().filter(|name| m.sandbox_dir(name).exists());
    let listed: Vec<_> = there
        .filter_map(|name| Some((*name, m.status(name).ok()?)))
        .collect();
    let running: Vec<_> = ALL
        .iter()
        .filter_map(|name| Some((*name, m.pid(name)?)))
        .collect();
    eprintln!("the old version left {listed:?}");
    cases.prepared("sandboxes that run", || {
        for name in ["run-on", "yml-on", "sdk-on", "sdk-again", "tui-lost"] {
            assert!(running.iter().any(|(n, _)| *n == name), "{name}");
        }
    });
    // (A path that is not there, for the cases that need one.)
    let missing = || m.root.join("not-prepared");
    Before {
        running,
        yml_on: seen(m, "yml-on").unwrap_or_default(),
        yml_rel: cfg!(target_os = "linux").then(|| seen(m, "yml-rel").unwrap_or_default()),
        blue: blue(&client).unwrap_or_default(),
        listed,
        session_clone: session_clone.unwrap_or_else(missing),
        after_quit,
        lost_clone: lost_clone.unwrap_or_else(missing),
        desktop_clone,
    }
}

/// The image, with the old program: everything needs it.
fn pull(m: &Machine) {
    if cfg!(windows) {
        // Windows gets a root certificate when its own TLS first needs it, and rc5
        // knows only those that are there: without this it pulls nothing from
        // Docker Hub on a new machine (fixed since, ad118644).
        let windows = PathBuf::from(std::env::var_os("SystemRoot").expect("SystemRoot"));
        let curl = windows.join("System32").join("curl.exe");
        // (Or from the registry that the image names.)
        let named = config().image.split('/').next().unwrap_or_default();
        let named = Some(named).filter(|host| host.contains('.') && *host != "docker.io");
        for host in [
            "index.docker.io",
            "auth.docker.io",
            "registry-1.docker.io",
            "production.cloudflare.docker.com",
        ]
        .into_iter()
        .chain(named)
        {
            let url = format!("https://{host}/v2/");
            let args = ["-sS", "-m", "30", "-o", "NUL", "-w", "%{http_code}", &url];
            eprintln!("{host}: {:?}", run(&mut command(&curl, &args), 40));
        }
    }
    let mut said = Vec::new();
    for wait in [5, 20, 0] {
        let mut pull = m.nanosb_command(&["pull", &config().image]);
        // Why, and not only that it could not.
        pull.env("NANOSB_LOG", "debug").env("RUST_BACKTRACE", "0");
        let last = run(&mut pull, 300);
        if last.code == Some(0) {
            return;
        }
        eprintln!("the old version does not pull: {last:?}");
        said.push(last.all());
        std::thread::sleep(Duration::from_secs(wait));
    }
    let names: Vec<_> = std::env::vars_os().map(|(name, _)| name).collect();
    let newest = |dir: PathBuf| {
        let files = std::fs::read_dir(dir).into_iter().flatten().flatten();
        let last = files.map(|f| f.path()).max();
        last.and_then(|f| std::fs::read_to_string(f).ok())
    };
    let log = newest(m.home.join("logs")).unwrap_or_default();
    panic!(
        "{} pulls no image: {}\nits log, the newest line first: {}\nset for it: {names:?}",
        m.old.tag(),
        said.join("\n"),
        log.lines().rev().take(60).collect::<Vec<_>>().join("\n")
    );
}

fn with_an_sdk(m: &Machine, client: &SandboxClient) {
    let mut on = spec("sdk-on");
    on.env.insert("SDK_WORD".into(), "from-the-sdk".into());
    on.labels.insert("team".into(), "blue".into());
    let on = client.create(on).unwrap();
    let volume = VolumeSpec {
        name: "kept".into(),
        dir: None,
        disk_image: None,
        fstype: None,
        quota_bytes: None,
        managed: false,
    };
    let volume = on.volume_create(volume).unwrap();
    let mut off = spec("sdk-off");
    off.labels.insert("team".into(), "blue".into());
    off.mounts
        .push(share(Path::new(volume.dir.as_ref().unwrap()), "/vol"));
    let off = client.create(off).unwrap();
    shell(
        &off,
        &format!("echo '{WORD}' > /vol/kept.txt && echo '{WORD}' > /root/kept.txt && sync"),
    )
    .unwrap();
    shell(&on, &format!("echo '{WORD}' > /root/kept.txt && sync")).unwrap();
    let mut again = spec("sdk-again");
    again.env.insert("SDK_WORD".into(), "from-the-sdk".into());
    client.create(again).unwrap();
    off.snapshot_create(Some("snap")).unwrap();
    // Neither is started. v0.3.0 copies `state.json`, so the fork of a sandbox that
    // runs has its source's state and process ids.
    off.snapshot_fork("snap", "forked").unwrap();
    on.snapshot_create(Some("snap-on")).unwrap();
    on.snapshot_fork("snap-on", "fork-on").unwrap();
    off.stop(false).unwrap();
    is_down(&m.sandbox_dir("sdk-off")).unwrap();
    // One that v0.3.0 has running, with the exec channel of its source.
    if m.old == Old::V030 {
        // (Of a stopped source: a copied state that says `running` is believed for as
        // long as the source's process is listed.)
        let mut source = spec("sdk-src");
        source.env.insert("SDK_WORD".into(), "from-the-sdk".into());
        let source = client.create(source).unwrap();
        source.stop(false).unwrap();
        is_down(&m.sandbox_dir("sdk-src")).unwrap();
        source.snapshot_create(Some("snap-down")).unwrap();
        source.snapshot_fork("snap-down", "fork-run").unwrap();
        client.sandbox("fork-run").start().unwrap();
        within(60, || m.pid("fork-run").ok_or_else(|| "it is down".into())).unwrap();
    }
}

const ALL: [&str; 16] = [
    "run-on",
    "run-off",
    "yml-on",
    "yml-off",
    "yml-old",
    "yml-rel",
    "sdk-on",
    "sdk-off",
    "sdk-again",
    "sdk-src",
    "forked",
    "fork-on",
    "fork-run",
    "tui-quit",
    "tui-lost",
    "desk",
];

/// What the desktop app of rc5 leaves of a sandbox with a project: a clone under
/// `clones/`, the sandbox on it with the app's labels, and its pane in
/// `workspace.json`. The app has no way to run without a window, so its create is
/// done here with the same calls: a clone, and its helper's create.
fn desktop(m: &Machine, client: &SandboxClient) -> PathBuf {
    let user = m.root.join("desk");
    project(&user);
    let clone = m.clones.join("de5c70b0de5c70b0").join("a1b2c3d4");
    std::fs::create_dir_all(clone.parent().unwrap()).unwrap();
    let (from, to) = (user.to_str().unwrap(), clone.to_str().unwrap());
    git(&m.root, &["clone", "-q", "--local", from, to]).unwrap();
    git(&clone, &["checkout", "-q", "-b", "nanosb/a1b2c3d4"]).unwrap();
    let mut spec = spec("desk");
    for (label, value) in [
        ("nanosb.agent", "claude"),
        ("nanosb.project", from),
        ("nanosb.branch", "nanosb/a1b2c3d4"),
    ] {
        spec.labels.insert(label.into(), value.into());
    }
    spec.mounts.push(share(&clone, "/home/developer/desk"));
    client.create(spec).unwrap();
    std::fs::write(clone.join("unsaved.txt"), WORD).unwrap();
    let base = git(&clone, &["rev-parse", "HEAD"]).unwrap();
    let pane = json!({
        "id": 1, "sandbox": "desk", "agent": "claude", "display_name": null,
        "mode": "Interactive", "model": null, "project": user, "branch": null,
        "folder": false, "created": true, "project_clone": {
            "source_path": user, "worktree_base": clone,
            "layout": { "kind": "SingleRepo", "repo_path": user, "current_branch": "main" },
            "created_branches": [[user, "nanosb/a1b2c3d4"]], "deferred_branch": null,
            "base": base,
        },
    });
    let desktop = m.home.join("desktop");
    std::fs::create_dir_all(&desktop).unwrap();
    let workspace = json!({
        "version": 1, "panes": [pane], "focused": 1, "zoomed": null, "hidden": [],
        "layout": "tabs",
    });
    std::fs::write(desktop.join("workspace.json"), workspace.to_string()).unwrap();
    clone
}

// ---- With the new programs -------------------------------------------------

/// The new files over the old ones, while sandboxes run. (On Windows a file in use
/// can't be replaced, only renamed: what `install.ps1` does then is its own test.)
fn install_new(m: &Machine, cases: &mut Cases) {
    for (from, to) in &config().new {
        let to = m.home.join(to);
        if let Err(e) = place(from, &to) {
            eprintln!("in use, renamed: {}: {e}", to.display());
            std::fs::rename(&to, to.with_extension("in-use")).unwrap();
            place(from, &to).unwrap();
        }
    }
    cases.case("the new version is the one that runs", || {
        let said = m.nanosb(&["--version"]).ok()?;
        check(
            said.trim() == format!("nanosb {}", env!("CARGO_PKG_VERSION")),
            || said,
        )
    });
}

fn what_is_there(m: &Machine, before: &Before, cases: &mut Cases) {
    cases.case("ps lists every sandbox as the old version did", || {
        let mut wrong = Vec::new();
        // (v0.3.0 takes a fork for its source: see "a fork that never ran".)
        let listed = before.listed.iter();
        for (name, was) in listed.filter(|(name, _)| !name.starts_with("fork")) {
            let is = m.status(name);
            if is.as_ref() != Ok(was) {
                wrong.push(format!("{name} was {was}: {is:?}"));
            }
        }
        check(wrong.is_empty(), || wrong.join("; "))
    });
    cases.case("describe reads a sandbox of the old version", || {
        let said = m.nanosb(&["describe", "sdk-off"]).ok()?;
        check(said.contains(&config().image), || said)
    });
    cases.case("the image is still there", || {
        let said = m.nanosb(&["images"]).ok()?;
        let name = config().image.rsplit('/').next().unwrap();
        check(said.contains(name.split(':').next().unwrap()), || said)
    });
    session_is_listed(m, &m.root.join("session"), cases);
}

fn session_is_listed(m: &Machine, session: &Path, cases: &mut Cases) {
    cases.case("the project of the TUI is still registered", || {
        let said = m.nanosb(&["--format", "json", "projects"]).ok()?;
        check(said.contains("session"), || said)
    });
    cases.case("the session is listed", || {
        let args = ["--format", "json", "sessions", "--project"];
        let args = [&args[..], &[session.to_str().unwrap()]].concat();
        let said = m.nanosb(&args).ok()?;
        let rows: Value = serde_json::from_str(&said).map_err(|e| format!("{e}: {said}"))?;
        let rows = rows["sessions"].as_array().map(Vec::len);
        check(rows == Some(1), || said)
    });
}

/// Nothing of the new version has touched what runs.
fn what_runs_goes_on(m: &Machine, before: &Before, cases: &mut Cases) {
    let same = |name: &str| {
        let was = before.running.iter().find(|(n, _)| *n == name).unwrap().1;
        check(m.pid(name) == Some(was), || {
            format!("its VM was {was}: {}", m.state(name))
        })
    };
    for (name, word) in [("run-on", "$RUN_WORD"), ("sdk-on", "$SDK_WORD")] {
        cases.case(
            &format!("{name} goes on: exec sees its files and env"),
            || {
                same(name)?;
                let want = match name {
                    "run-on" => "from-the-flag",
                    _ => "from-the-sdk",
                };
                // The guest agent of v0.3.0, which runs on, loses the end of the output
                // of about one short command in fifty, for that version too.
                within(10, || {
                    let said = m.sh(name, &format!("cat /root/kept.txt; echo {word}"))?;
                    check(said == format!("{WORD}\n{want}\n"), || said)
                })
            },
        );
    }
    cases.case("run-on goes on: its log grows", || {
        let ticks = || {
            let said = m.nanosb(&["logs", "run-on"]).ok()?;
            Ok::<_, String>(said.matches("tick").count())
        };
        let was = ticks()?;
        within(20, || {
            let now = ticks()?;
            check(now > was, || format!("{was} lines, then {now}"))
        })
    });
    cases.case("run-on goes on: pause and resume", || {
        m.nanosb(&["pause", "run-on"]).ok()?;
        m.nanosb(&["resume", "run-on"]).ok()?;
        same("run-on")?;
        m.sh("run-on", "true").map(drop)
    });
}

/// The rows of `nanosb apply`: `name: action`.
fn apply(m: &Machine, cwd: &Path, more: &[&str]) -> Result<Vec<(String, String)>, String> {
    let manifest = app(m).manifest;
    let args = [
        &[
            "--format",
            "json",
            "apply",
            "-f",
            manifest.to_str().unwrap(),
        ],
        more,
    ]
    .concat();
    let said = m.nanosb_in(cwd, &args).ok()?;
    let rows: Value = serde_json::from_str(&said).map_err(|e| format!("{e}: {said}"))?;
    let text = |row: &Value, key: &str| row[key].as_str().unwrap_or_default().to_string();
    let mut rows: Vec<_> = (rows.as_array().into_iter().flatten())
        .map(|row| (text(row, "name"), text(row, "action")))
        .collect();
    rows.sort();
    Ok(rows)
}

fn apply_again(m: &Machine, before: &Before, cases: &mut Cases) {
    let app = app(m);
    // The old version was called in the manifest's folder and noted `sandbox.yml`.
    cases.case(
        "yml-old starts without an apply, from another folder",
        || {
            let said = m.nanosb(&["restart", "yml-old"]);
            match said.code {
                Some(0) => in_apply(m, "yml-old").map_err(|e| format!("{e}\n{}", said.all())),
                _ => check(said.all().contains("YML_WORD"), || {
                    format!("what is missing is not named: {}", said.all())
                }),
            }
        },
    );
    let unchanged = [("yml-off", "started"), ("yml-on", "unchanged")]
        .map(|(name, action)| (name.to_string(), action.to_string()));
    let same = |rows: Vec<(String, String)>| {
        let two = |(name, _): &&(String, String)| name == "yml-off" || name == "yml-on";
        let rows: Vec<_> = rows.iter().filter(two).cloned().collect();
        check(rows == unchanged, || format!("{rows:?}"))
    };
    for (from, cwd) in [("its folder", &app.dir), ("another folder", &m.root)] {
        let name = format!("apply --dry-run of the unchanged file, from {from}, remakes nothing");
        cases.case(&name, || same(apply(m, cwd, &["--dry-run"])?));
    }
    cases.case("apply of the unchanged file starts what is stopped", || {
        same(apply(m, &app.dir, &[])?)
    });
    // What runs since the old version, and works.
    let rel = before.yml_rel.as_ref().map(|saw| ("yml-rel", saw));
    let on: Vec<_> = [("yml-on", &before.yml_on)]
        .into_iter()
        .chain(rel)
        .collect();
    cases.case("apply leaves what runs alone", || {
        for (name, _) in &on {
            let was = before.running.iter().find(|(n, _)| n == name);
            let was = was.map(|(_, pid)| *pid);
            check(was.is_some() && m.pid(name) == was, || {
                format!("its VM was {was:?}: {}", m.state(name))
            })?;
        }
        Ok(())
    });
    if m.old == Old::V030 {
        cases.case("apply says that v0.3.0 gave what runs no `mounts:`", || {
            let manifest = app.manifest.to_str().unwrap();
            let said = m.nanosb_in(&app.dir, &["apply", "--dry-run", "-f", manifest]);
            let lacks = "'yml-on' still runs with the older nanosb that started it: its `mounts:`";
            check(said.err.contains(lacks), || format!("{said:?}"))
        });
    }
    for (name, saw) in &on {
        cases.case(&format!("{name} goes on as before"), || {
            let said = seen(m, name)?;
            check(said == **saw, || {
                format!("it saw {saw:?} and sees {said:?}")
            })
        });
    }
    let made_again = before.yml_rel.is_none().then_some("yml-rel");
    for name in ["yml-off"].into_iter().chain(made_again) {
        cases.case(&format!("{name} has its project, env and data"), || {
            in_apply(m, name)
        });
    }
    // The supervisor of the old version does it, with the new program for its VM: what
    // that version did not mount is still not there.
    for (name, saw) in &on {
        cases.case(&format!("{name} restarts, from another folder"), || {
            let told = restart_running(m, name, &["YML_WORD=from-the-file"])?;
            let Err(lacks) = in_apply(m, name) else {
                return Ok(());
            };
            let said = seen(m, name)?;
            check(said == **saw, || lacks)?;
            check(told.contains("`mounts:` are not in it"), || {
                format!("what is still missing is not said: {told}")
            })
        });
    }
    if let Some(name) = made_again {
        cases.case(&format!("{name} restarts, from another folder"), || {
            let was = m.pid(name);
            m.nanosb(&["restart", name]).ok()?;
            let is = m.pid(name);
            check(is.is_some() && is != was, || {
                format!("its VM was {was:?}: {}", m.state(name))
            })?;
            in_apply(m, name)
        });
    }
}

/// Restart a sandbox that runs since the old version. Its supervisor does that in
/// place, with the new program for the VM. On Linux it does not find that program,
/// which is said before anything is stopped, with what to do; the user does that, with
/// the values `env` of the old run. What was said.
fn restart_running(m: &Machine, name: &str, env: &[&str]) -> Result<String, String> {
    let was = m.pid(name).ok_or("it does not run")?;
    let channel = m.sandbox_dir(name).join("exec.sock").exists();
    if channel {
        m.sh(name, &format!("echo '{WORD}' > /{OUTSIDE} && sync"))?;
    }
    let said = m.nanosb(&["restart", name]);
    if cfg!(target_os = "linux") {
        let text = said.all();
        let refused = said.code != Some(0) && text.contains("Nothing was stopped");
        check(refused, || format!("it was not refused: {said:?}"))?;
        // It goes on: its log grows, or its agent answers.
        std::thread::sleep(Duration::from_secs(2));
        check(m.pid(name) == Some(was), || m.state(name).to_string())?;
        match channel {
            true => m.sh(name, "true")?,
            false => seen(m, name)?,
        };
        way_out(m, name, &text, env)?;
    }
    let text = said.all();
    if !cfg!(target_os = "linux") {
        said.ok()?;
    }
    let is = m.pid(name);
    check(is.is_some() && is != Some(was), || {
        format!("its VM was {was}: {}", m.state(name))
    })?;
    // In place it goes on with its files; a new run of a sandbox of v0.3.0 has those
    // of the image, which is why they are copied out first.
    if channel && !(m.old == Old::V030 && cfg!(target_os = "linux")) {
        let kept = m.sh(name, &format!("cat /{OUTSIDE}"))?;
        check(kept.trim_end() == WORD, || kept.clone())?;
    }
    Ok(text)
}

/// What the refusal `text` of a restart in place tells the user to do, to its end, with
/// the values `env` that they noted.
fn way_out(m: &Machine, name: &str, text: &str, env: &[&str]) -> Result<(), String> {
    let stop = text.find(&format!("`nanosb stop {name}`"));
    let stop = stop.ok_or_else(|| text.to_string())?;
    let commands = || text.split('`').skip(1).step_by(2);
    // Before the stop: what ends with the run.
    if m.old == Old::V030 {
        let copy = commands().find(|c| c.starts_with("cp "));
        let copy = copy.ok_or_else(|| format!("its files are not named: {text}"))?;
        check(text.find(copy) < Some(stop), || text.to_string())?;
        m.typed(copy)?;
        let copied = m.root.join(format!("{name}-files"));
        for file in ["etc/passwd", OUTSIDE] {
            // (Only one with an exec channel was given the second.)
            let given = file != OUTSIDE || m.sandbox_dir(name).join("exec.sock").exists();
            check(!given || copied.join(file).exists(), || {
                format!("{copy}: no {file}")
            })?;
        }
    }
    let shows = text.split_once("` shows them").map(|(before, _)| before);
    if let Some(shows) = shows.and_then(|before| before.rsplit('`').next()) {
        let said = m.typed(shows)?;
        eprintln!("`{shows}` showed {} bytes", said.len());
        // (What v0.3.0 gave a fork none of, it can't show.)
        let had = name != "fork-run";
        let lacks = env.iter().find(|given| {
            let (name, value) = given.split_once('=').unwrap();
            had && !(said.contains(name) && said.contains(value))
        });
        check(lacks.is_none(), || format!("{shows}: no {lacks:?}"))?;
    }
    let start = commands().find(|part| part.starts_with("nanosb restart"));
    let start = start.ok_or_else(|| format!("no way to start it: {text}"))?;
    // One of which no names are on record: the user gives each that they noted.
    let all: Vec<_> = env.iter().map(|e| format!("-e {e}")).collect();
    let start = start.replace("-e NAME=VALUE", &all.join(" "));
    let words = start.split_whitespace().skip(1).map(|word| {
        // `<name>=VALUE`, or `<name>` for one of the shell.
        let name = format!("{}=", word.strip_suffix("=VALUE").unwrap_or(word));
        let given = env.iter().find(|e| e.starts_with(&name));
        given.copied().unwrap_or(word)
    });
    m.stop(name)?;
    m.nanosb(&words.collect::<Vec<_>>()).ok().map(drop)
}

/// A file in a guest that is in no mounted folder.
const OUTSIDE: &str = "root/outside.txt";

/// The sandbox `name` of the manifest has everything that it says.
fn in_apply(m: &Machine, name: &str) -> Result<(), String> {
    let said = seen(m, name)?;
    let want = format!("the user's\n{WORD}\nenv: from-the-file\n");
    check(said == want, || format!("it sees {said:?}"))
}

/// The words that a client of v0.3.0 has for capabilities; another one in
/// `hello_ok` is an answer that it can't read.
const V030_CAPABILITIES: [&str; 16] = [
    "lifecycle",
    "exec",
    "fs",
    "logs",
    "metrics",
    "volumes",
    "secrets",
    "snapshots",
    "pause",
    "restart",
    "networking",
    "handles",
    "ephemeral",
    "signal",
    "wait",
    "exec_pty",
];

fn clients_of_both_versions(m: &Machine, cases: &mut Cases) {
    let helper = m.helper();
    let version = m.old.version();
    cases.case(
        "a client of protocol 1.0.0 can read the new helper's hello",
        || {
            let hello = helper.ask_as(version, json!({ "type": "hello" }))?;
            let words = hello["capabilities"]
                .as_array()
                .cloned()
                .unwrap_or_default();
            let new: Vec<_> = (words.iter().filter_map(Value::as_str))
                .filter(|word| !V030_CAPABILITIES.contains(word))
                .collect();
            check(hello["protocol"] == "1.0.0", || hello.to_string())?;
            check(!words.is_empty() && new.is_empty(), || {
                format!("new to it: {new:?}")
            })
        },
    );
    // The requests as v0.3.0 and rc5 write them, with every field they send.
    let spec = json!({
        "image": config().image, "name": "old-client", "cpus": 1, "memory_mb": 512,
        "timeout_secs": 0, "env": { "SDK_WORD": "from-an-old-client" }, "labels": { "team": "red" },
        "mounts": [], "ephemeral": false, "command_args": [], "pull_policy": "missing",
        "network": {
            "enabled": true, "publish": [], "dns": [], "dns_zones": {},
        },
    });
    let mut plain = spec.clone();
    plain["name"] = json!("old-plain");
    plain["env"] = json!({});
    let requests = [
        ("create", json!({ "type": "create", "spec": spec }), "ok"),
        (
            "list by label",
            json!({ "type": "list", "all": true, "label": "team=red" }),
            "list",
        ),
        (
            "exec",
            json!({
                "type": "exec", "name": "old-client", "command": "sh",
                "args": ["-c", "echo $SDK_WORD"], "env": {}, "rlimits": [],
            }),
            "exec_result",
        ),
        (
            "stop",
            json!({ "type": "stop", "name": "old-client", "force": false }),
            "ok",
        ),
        (
            "status",
            json!({ "type": "status", "name": "old-client" }),
            "status",
        ),
        // The values are saved nowhere, and an old client can't give them again.
        (
            "start without its env",
            json!({ "type": "start", "name": "old-client" }),
            "error",
        ),
        (
            "remove",
            json!({ "type": "remove", "name": "old-client", "force": true }),
            "ok",
        ),
        (
            "create without env",
            json!({ "type": "create", "spec": plain }),
            "ok",
        ),
        (
            "stop of that",
            json!({ "type": "stop", "name": "old-plain", "force": false }),
            "ok",
        ),
        (
            "start",
            json!({ "type": "start", "name": "old-plain" }),
            "ok",
        ),
        (
            "remove of that",
            json!({ "type": "remove", "name": "old-plain", "force": true }),
            "ok",
        ),
    ];
    for (what, request, want) in requests {
        cases.case(&format!("an old client's {what}"), || {
            // A stop is answered before the sandbox is down, as in the old helper.
            let answer = within(if what.starts_with("start") { 60 } else { 0 }, || {
                let answer = helper.ask_as(version, request.clone())?;
                check(answer["type"] == want, || answer.to_string())?;
                let named = want != "error" || answer.to_string().contains("SDK_WORD");
                check(named, || answer.to_string())?;
                Ok(answer)
            })?;
            match what {
                "list by label" => {
                    let text = answer.to_string();
                    check(
                        text.contains("old-client") && !text.contains("sdk-on"),
                        || text,
                    )
                }
                "exec" => check(answer["stdout"] == "from-an-old-client\n", || {
                    answer.to_string()
                }),
                _ => Ok(()),
            }
        });
    }
}

fn stops_and_starts(m: &Machine, before: &Before, cases: &mut Cases) {
    let helper = m.helper();
    let client = helper.client();
    cases.case("the labels of the old version still select", || {
        let names = blue(&client)?;
        check(names == before.blue, || {
            format!("{names:?}, not {:?}", before.blue)
        })
    });
    cases.case(
        "a fork that never ran is removed, and its source runs on",
        || {
            let was = m.pid("sdk-on");
            let status = m.status("fork-on")?;
            let taken = || format!("it is listed as {status}, as its source is");
            let listed = check(status.starts_with("stopped"), taken);
            let mut rm = m.nanosb_command(&["rm", "-f", "fork-on"]);
            run(&mut rm, 60).ok().and(listed)?;
            check(!m.sandbox_dir("fork-on").exists(), || {
                "its folder is left".into()
            })?;
            check(was.is_some() && m.pid("sdk-on") == was, || {
                format!("sdk-on was {was:?}: {}", m.state("sdk-on"))
            })?;
            m.sh("sdk-on", "true").map(drop)
        },
    );
    cases.case("sdk-again, with an exec channel, restarts", || {
        restart_running(m, "sdk-again", &["SDK_WORD=from-the-sdk"])?;
        within(10, || {
            let said = m.sh("sdk-again", "echo $SDK_WORD")?;
            check(said == "from-the-sdk\n", || said)
        })?;
        m.stop("sdk-again")
    });
    if m.old == Old::V030 {
        cases.case("a fork that ran gets an exec channel of its own", || {
            let was = m.pid("fork-run").ok_or("it does not run")?;
            let refused = told(client.sandbox("fork-run").restart());
            let why = refused.err().unwrap_or_default();
            check(why.contains("exec channel of 'sdk-src'"), || {
                format!("a restart in place: {why:?}")
            })?;
            check(m.pid("fork-run") == Some(was), || {
                m.state("fork-run").to_string()
            })?;
            // (v0.3.0 started it without its source's variables. The user gives them.)
            way_out(m, "fork-run", &why, &["SDK_WORD=from-the-sdk"])?;
            let said = m.sh("fork-run", "echo $SDK_WORD")?;
            check(said == "from-the-sdk\n", || {
                format!("{said:?} after: {why}")
            })?;
            let channel = m.sandbox_dir("fork-run").join("exec.sock");
            check(channel.exists(), || format!("no {}", channel.display()))?;
            m.stop("fork-run")
        });
    }
    cases.case("sdk-off starts with its volume and can write to it", || {
        let sandbox = client.sandbox("sdk-off");
        told(sandbox.start())?;
        let said = shell(&sandbox, "cat /vol/kept.txt && echo more >> /vol/kept.txt")?;
        check(said == format!("{WORD}\n"), || said)
    });
    cases.case("the volume of the old version is listed", || {
        let volumes = told(client.sandbox("sdk-off").volume_list())?;
        check(volumes.iter().any(|v| v.name == "kept"), || {
            format!("{volumes:?}")
        })
    });

    // `run -e` keeps no values (secrets): the user is told which are missing.
    cases.case("run-off does not start silently without its env", || {
        let said = m.nanosb(&["restart", "run-off"]);
        if said.code == Some(0) {
            let env = m.sh("run-off", "echo $RUN_WORD")?;
            return check(
                env == "from-the-flag\n" || said.all().contains("RUN_WORD"),
                || format!("it started without RUN_WORD and said: {}", said.all()),
            );
        }
        check(said.all().contains("RUN_WORD"), || {
            format!("RUN_WORD is not named: {}", said.all())
        })
    });
    cases.case("run-off starts without its env when told to", || {
        m.nanosb(&["restart", "--allow-no-env", "run-off"]).ok()?;
        m.sh("run-off", "true").map(drop)
    });
    if m.old != Old::V030 {
        // A sandbox of v0.3.0 has no disk of its own: each of its starts made
        // the root file system anew.
        for name in ["run-off", "sdk-off"] {
            cases.case(&format!("{name} has the files of its own disk"), || {
                let said = m.sh(name, "cat /root/kept.txt")?;
                check(said == format!("{WORD}\n"), || said)
            });
        }
    }

    cases.case("cache prune leaves run-on its root", || {
        // v0.3.0 has the root of a running sandbox in `bundles/`, and prune takes
        // there what is older than an hour. (Only run-on's: others go on below.)
        let old = std::time::SystemTime::now() - Duration::from_secs(2 * 3600);
        for bundle in std::fs::read_dir(m.home.join("bundles")).unwrap() {
            let bundle = bundle.unwrap().path();
            let root = bundle.join("rootfs");
            if !root.exists() || root.join("root").join("run-on").exists() {
                filetime::set_file_mtime(&bundle, old.into()).map_err(|e| e.to_string())?;
            }
        }
        m.nanosb(&["cache", "prune"]).ok()?;
        let said = m.sh("run-on", "cat /root/kept.txt")?;
        check(said == format!("{WORD}\n"), || said)
    });
    for name in ["run-on", "sdk-on"] {
        cases.case(
            &format!("{name}, running since the old version, stops"),
            || {
                let was = before.running.iter().find(|(n, _)| *n == name).unwrap().1;
                let said = m.nanosb(&["stop", name]);
                // (In a terminal it asks first: `tests/forks_cli.rs`.)
                let named = said
                    .err
                    .contains("(/root, installed packages) are deleted now");
                check(named == (m.old == Old::V030), || format!("{said:?}"))?;
                said.ok()?;
                let status = m.status(name)?;
                check(status.starts_with("stopped"), || status)?;
                check(!nanosb_platform::process::is_alive(was as i32), || {
                    format!("its VM {was} still runs")
                })
            },
        );
    }
    cases.case("run-on starts again", || {
        m.nanosb(&["restart", "--allow-no-env", "run-on"]).ok()?;
        if m.old == Old::V030 {
            return m.sh("run-on", "true").map(drop);
        }
        let said = m.sh("run-on", "cat /root/kept.txt")?;
        check(said == format!("{WORD}\n"), || said)
    });
    cases.case("a sandbox of the old version is removed", || {
        m.nanosb(&["rm", "-f", "run-on"]).ok()?;
        check(!m.sandbox_dir("run-on").exists(), || {
            "its folder is left".into()
        })
    });
}

fn snapshots(m: &Machine, cases: &mut Cases) {
    let helper = m.helper();
    let client = helper.client();
    cases.case("the snapshot is listed", || {
        let all = told(client.snapshots())?;
        check(all.iter().any(|s| s.id == "snap"), || format!("{all:?}"))
    });
    for (how, name) in [("restored", "sdk-back"), ("forked", "sdk-fork")] {
        cases.case(&format!("the snapshot is {how}, with the volume"), || {
            let sandbox = client.sandbox("sdk-off");
            match how {
                "restored" => told(sandbox.snapshot_restore("snap", name))?,
                _ => told(sandbox.snapshot_fork("snap", name))?,
            }
            let sandbox = client.sandbox(name);
            told(sandbox.start())?;
            let said = shell(&sandbox, "head -n 1 /vol/kept.txt")?;
            check(said == format!("{WORD}\n"), || said)?;
            if m.old != Old::V030 {
                let said = shell(&sandbox, "cat /root/kept.txt")?;
                check(said == format!("{WORD}\n"), || format!("its disk: {said}"))?;
            }
            told(sandbox.stop(false))?;
            told(sandbox.wait_until_stopped(Duration::from_secs(60)))?;
            told(sandbox.remove(false))
        });
    }
    // The saved paths of a fork of v0.3.0 are its source's.
    let (source, fork) = (client.sandbox("sdk-off"), client.sandbox("forked"));
    cases.case(
        "the fork of the old version starts, its source is down",
        || {
            if m.pid("sdk-off").is_some() {
                m.stop("sdk-off")?;
            }
            told(fork.start())?;
            let said = shell(&fork, "head -n 1 /vol/kept.txt")?;
            check(said == format!("{WORD}\n"), || said)?;
            m.stop("forked")
        },
    );
    cases.case(
        "the fork of the old version starts beside its source",
        || {
            told(source.start())?;
            shell(&source, "touch /tmp/the-source")?;
            told(fork.start())?;
            let said = shell(&fork, "ls /tmp")?;
            check(!said.contains("the-source"), || {
                "what goes to the fork arrives in its source".into()
            })
        },
    );
    cases.case("the source goes on beside its fork", || {
        let said = shell(&source, "ls /tmp")?;
        check(said.contains("the-source"), || said)?;
        if m.pid("forked").is_some() {
            m.stop("forked")?;
        }
        shell(&source, "true").map(drop)
    });
    cases.case("the snapshot is removed", || {
        for snapshot in ["snap", "snap-on", "snap-down"] {
            if snapshot == "snap-down" && m.old != Old::V030 {
                continue;
            }
            told(client.sandbox("sdk-off").snapshot_remove(snapshot))?;
        }
        let all = told(client.snapshots())?;
        check(all.is_empty(), || format!("{all:?}"))
    });
}

fn sessions(m: &Machine, before: &Before, cases: &mut Cases) {
    let session = m.root.join("session");
    cases.case("the session's work is all there", || {
        safe(&session, &before.session_clone, "before-quit.txt")?;
        if before.after_quit {
            safe(&session, &before.session_clone, "after-quit.txt")?;
        }
        Ok(())
    });
    let mut tui = None;
    cases.case("nanosb -r resumes the session", || {
        let opened = tui.insert(resume(m, &session));
        within(240, || {
            let up = m.pid("tui-quit").is_some();
            let screen = opened.screen();
            // Its start is over: what the TUI shows is of a sandbox that runs.
            check(
                up && opened.exit_code().is_none() && screen.contains("tui-quit"),
                || {
                    format!(
                        "exit {:?}, {}:\n{screen}",
                        opened.exit_code(),
                        m.state("tui-quit")
                    )
                },
            )
        })?;
        // It stays up: a refused start shows only after a moment.
        std::thread::sleep(Duration::from_secs(5));
        let screen = opened.screen();
        check(
            !screen.contains("already") && !screen.contains("Failed"),
            || screen,
        )
    });
    if m.old == Old::V030 {
        // Its TUI had the sandbox work in the project's own folder, not in the clone.
        cases.case("the TUI says where the session's work is", || {
            let screen = tui.as_ref().map(Pty::screen).unwrap_or_default();
            // (The popup cuts the lines, with its border between them.)
            let text: String = screen.chars().filter(char::is_ascii_alphanumeric).collect();
            let named = ["projectsownfolder", "Nothingwasmovedorlost", "commitit"];
            check(named.iter().all(|part| text.contains(part)), || screen)
        });
    } else {
        cases.case(
            "the resumed sandbox goes on with the session's work",
            || {
                let dir = in_guest(m, "tui-quit")?;
                let said = m.sh("tui-quit", &format!("cat '{dir}/before-quit.txt'"))?;
                check(said == WORD, || said)
            },
        );
    }
    cases.case("the resumed sandbox can work on the project", || {
        let dir = in_guest(m, "tui-quit")?;
        let write = format!("printf '%s' \"{WORD}\" > '{dir}/resumed.txt'");
        m.sh("tui-quit", &write).map(drop)
    });
    cases.case("the resumed session ends with /quit", || match &tui {
        Some(tui) => quit(tui),
        None => Err("it was not resumed".into()),
    });
    drop(tui);
    cases.case("the work after the resume is kept", || {
        safe(&session, &before.session_clone, "resumed.txt")
    });
    if m.old == Old::V030 {
        return;
    }
    if cfg!(windows) {
        // The clone that rc5 made and never worked in: a session may outlive it.
        cases.case("the session's unused clone is removed", || {
            std::fs::remove_dir_all(&before.session_clone).map_err(|e| e.to_string())
        });
    }
    // The first of these saves a session without that clone, and the next has only it.
    for time in ["second", "third"] {
        cases.case(&format!("the {time} resume goes on with that work"), || {
            let tui = resume(m, &session);
            tui_up(m, &tui, "tui-quit")?;
            let dir = in_guest(m, "tui-quit")?;
            let said = m.sh("tui-quit", &format!("cat '{dir}/resumed.txt'"))?;
            check(said == WORD, || format!("{said}\n{}", tui.screen()))?;
            quit(&tui)
        });
    }
}

fn resume(m: &Machine, project: &Path) -> Pty {
    let nanosb = m.home.join("bin").join(format!("nanosb{EXE}"));
    let args = ["-r", "--project", project.to_str().unwrap()];
    Pty::spawn(&nanosb, &args, &m.root.join("cwd"), &[], 140, 42)
}

/// `gc` and `cleanup`: nothing that is not saved goes.
fn clean_up(m: &Machine, before: &Before, cases: &mut Cases) {
    let lost = m.root.join("lost");
    let cleanup = || {
        m.nanosb(&["cleanup", "--project", lost.to_str().unwrap()])
            .ok()
    };
    // (The sandbox of v0.3.0 works in the project's folder. Its clone, which nothing
    // works in and no session names, is saved and goes.)
    cases.case(
        "cleanup touches nothing that a running sandbox works in",
        || {
            check(m.pid("tui-lost").is_some(), || "tui-lost is down".into())?;
            let said = cleanup()?;
            eprintln!("cleanup beside tui-lost: {said}");
            // On the host first: what the guest says of it comes after.
            if works_in(m, "tui-lost", &before.lost_clone) {
                let left = std::fs::read_to_string(before.lost_clone.join("unsaved.txt"));
                check(left.as_ref().is_ok_and(|text| text == WORD), || {
                    format!("the clone was touched: {left:?}; {said}")
                })?;
            }
            if cfg!(windows) {
                // Its records name the clone, though it works on its own disk: nobody
                // but the guest has its work until a stop.
                check(before.lost_clone.join(".git").exists(), || {
                    format!("the clone is gone: {said}")
                })?;
            } else {
                safe(&lost, &before.lost_clone, "unsaved.txt")
                    .map_err(|e| format!("{e}\n{said}"))?;
            }
            let read = format!("cat '{}/unsaved.txt'", in_guest(m, "tui-lost")?);
            let got = m.sh("tui-lost", &read)?;
            check(got == WORD, || format!("{got}\n{said}"))
        },
    );
    cases.case("a TUI's sandbox stops, and its work is kept", || {
        m.stop("tui-lost")?;
        safe(&lost, &before.lost_clone, "unsaved.txt")
    });
    cases.case("cleanup saves the clone of a TUI that was cut off", || {
        let said = cleanup()?;
        safe(&lost, &before.lost_clone, "unsaved.txt")?;
        check(!before.lost_clone.exists(), || {
            format!("the clone is still there: {said}")
        })
    });
    if let Some(clone) = &before.desktop_clone {
        cases.case("the desktop's sandbox stops, and its work is kept", || {
            m.stop("desk")?;
            safe(&m.root.join("desk"), clone, "unsaved.txt")
        });
    }
    // With every sandbox down, gc looks at the clones too.
    for name in ALL {
        if m.pid(name).is_some() {
            let _ = m.stop(name);
        }
    }
    if cfg!(windows) {
        cases.case(
            "the work on the disks of apply's sandboxes is saved",
            || {
                for name in ["yml-on", "yml-off", "yml-old"] {
                    let got = saved(&app(m).dir.join(name), &format!("{name}.txt"))?;
                    check(got == WORD, || format!("{name}: {got}"))?;
                }
                Ok(())
            },
        );
    }
    if cfg!(windows) {
        cases.case("rm keeps a sandbox that works on its own disk", || {
            let said = m.nanosb(&["rm", "yml-off"]);
            let named = said.all().contains("--discard-unsaved");
            check(said.code != Some(0) && named, || format!("{said:?}"))?;
            check(m.sandbox_dir("yml-off").join("rw.ext4").exists(), || {
                "its disk is gone".into()
            })
        });
    }
    cases.case("gc deletes no clone that something still names", || {
        let said = gc(m)?;
        let session = &before.session_clone;
        check(session.exists() || cfg!(windows), || {
            format!("the session's is gone: {said}")
        })?;
        safe(&m.root.join("session"), session, "before-quit.txt")?;
        match &before.desktop_clone {
            Some(clone) => check(clone.join("unsaved.txt").exists(), || {
                format!("the desktop's is gone: {said}")
            }),
            None => Ok(()),
        }
    });
    #[cfg(unix)]
    cases.case(
        "gc ends a sandbox's lost gvproxy, and no other program's",
        || {
            let id = "5e3ab8d0-6c51-4a0e-9a57-0d2f1c3b4a59";
            let vfkit = format!("unixgram:///tmp/nanosb-{id}-vfkit.sock");
            let control = format!("unix:///tmp/nanosb-{id}-control.sock");
            let ours = [
                "--listen-vfkit",
                &vfkit,
                "-listen",
                &control,
                "-ssh-port",
                "-1",
            ];
            let ours = left_program(m, "ours", &ours)?;
            let podmans = ["-mtu", "1500", "-ssh-port", "50123"];
            let podmans = left_program(m, "podman", &podmans)?;
            let said = gc(m)?;
            within(10, || {
                check(!runs(ours), || format!("ours still runs: {said}"))
            })?;
            check(runs(podmans), || format!("the other one was ended: {said}"))
        },
    );
    cases.case("gc deletes nothing of the user's folders", || {
        let app = app(m);
        for (file, want) in [
            (app.dir.join("yml-rel").join("a.txt"), "the user's\n"),
            (app.dir.join("yml-on").join("a.txt"), "the user's\n"),
            (app.dir.join("data").join("host.txt"), WORD),
            (m.root.join("session").join("a.txt"), "the user's\n"),
        ] {
            let got =
                std::fs::read_to_string(&file).map_err(|e| format!("{}: {e}", file.display()))?;
            check(got == want, || format!("{}: {got}", file.display()))?;
        }
        let volume = m.home.join("volumes").join("kept").join("data");
        let got = std::fs::read_to_string(volume.join("kept.txt")).map_err(|e| e.to_string())?;
        check(got.starts_with(WORD), || got)
    });
}

#[cfg(unix)]
fn runs(pid: i32) -> bool {
    nanosb_platform::process::is_alive(pid)
}

/// A program called `gvproxy` in the folder `of`, whose parent is gone. (It is this
/// test's, and ends with it.)
#[cfg(unix)]
fn left_program(m: &Machine, of: &str, args: &[&str]) -> Result<i32, String> {
    use std::os::unix::fs::PermissionsExt;
    let program = m.root.join(of).join("gvproxy");
    std::fs::create_dir_all(program.parent().unwrap()).unwrap();
    std::fs::write(&program, "#!/bin/sh\nwhile :; do sleep 1; done\n").unwrap();
    std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
    let start = "\"$0\" \"$@\" > /dev/null 2>&1 & echo $!";
    let mut sh = command(Path::new("/bin/sh"), &["-c", start]);
    let pid = run(sh.arg(&program).args(args), 10).ok()?;
    pid.trim().parse().map_err(|e| format!("{e}: {pid}"))
}

/// `nanosb gc`. Whatever is wrong with it, no other program of this computer is
/// ended: it gets a `ps` that lists only this test's.
fn gc(m: &Machine) -> Result<String, String> {
    let mut gc = m.nanosb_command(&["gc"]);
    gc.current_dir(&m.root);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let bin = m.root.join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        let ps = bin.join("ps");
        let root = m.root.display();
        std::fs::write(
            &ps,
            format!("#!/bin/sh\n/bin/ps \"$@\" | grep -F '{root}'\n"),
        )
        .unwrap();
        std::fs::set_permissions(&ps, std::fs::Permissions::from_mode(0o755)).unwrap();
        let path = std::env::var("PATH").unwrap_or_default();
        gc.env("PATH", format!("{}:{path}", bin.display()));
    }
    run(&mut gc, 330).ok()
}
