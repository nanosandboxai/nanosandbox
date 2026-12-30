//! Hardened host-git commands for sandbox project clones.
//!
//! The sandbox agent has a read-write virtiofs mount over its clone of the
//! project repository.  This means the agent can rewrite the clone's
//! `.git/config`, `.git/hooks`, `.gitattributes`, etc.  The system `git`
//! honours `core.fsmonitor`, hooks, pager, editor, and many other config
//! keys from that config, so running `git status` / `git diff` / `git fetch`
//! in the clone without sanitisation is arbitrary code execution from the VM.
//!
//! So host git never works on the clone's `.git`: [`At::Clone`] runs it on a
//! git directory of the host's own, with settings the host wrote
//! ([`CloneGit`]). The flags of [`host_git`] stay as a second line.

use std::ffi::OsStr;
use std::path::PathBuf;
use std::process::{Command, Output};

use nanosb_platform::limited::{self, Done, Limits, Stopped};

// ---------------------------------------------------------------------------
// Public API
// ---------------------------------------------------------------------------

/// A `git` command with all agent-controllable config vectors disabled.
///
/// The returned [`Command`] is pre-configured with `-c` flags that override
/// every known git-config key that makes git run a program:
///
/// | Key | Why disabled |
/// |---|---|
/// | `core.fsmonitor` | Arbitrary command per file change |
/// | `core.hooksPath` | Hook directory (pre-commit, post-checkout, …) |
/// | `core.pager` | Arbitrary command for paged output |
/// | `core.editor` | Arbitrary command for editor invocation |
/// | `core.sshCommand` | Arbitrary command for SSH transport |
/// | `core.gitProxy` | Arbitrary command for network proxy |
/// | `core.askPass` | Arbitrary command for credential prompt |
/// | `core.alternateRefsCommand` | Arbitrary command for alternate refs |
/// | `core.attributesFile` | `.gitattributes` can specify filter drivers |
/// | `diff.external` | Arbitrary command for diffing |
/// | `uploadpack.packObjectsHook` | Arbitrary command during fetch/clone |
///
/// `--no-optional-locks` prevents background index-lock contention.
fn host_git() -> Command {
    let mut c = Command::new("git");
    c.args([
        "-c",
        "core.fsmonitor=false",
        "-c",
        "core.hooksPath=/dev/null",
        "-c",
        "core.pager=cat",
        "-c",
        "core.editor=false",
        "-c",
        "core.sshCommand=false",
        "-c",
        "core.gitProxy=",
        "-c",
        "core.askPass=",
        "-c",
        "core.alternateRefsCommand=",
        "-c",
        "core.attributesFile=/dev/null",
        "-c",
        "diff.external=",
        "-c",
        "uploadpack.packObjectsHook=",
        "-c",
        "credential.helper=",
        "-c",
        "merge.verifySignatures=false",
        "-c",
        "gpg.program=false",
        // Block `ext::` remote helpers (arbitrary command execution via a remote URL).
        "-c",
        "protocol.ext.allow=never",
        "--no-optional-locks",
    ]);
    // Those the caller was started with (from a git hook, say) name other
    // repositories and programs.
    for (name, _) in std::env::vars_os() {
        if name.to_string_lossy().starts_with("GIT_") {
            c.env_remove(name);
        }
    }
    // Ignore the host user's global/system git config entirely: a poisoned
    // ~/.gitconfig (`url.*.insteadOf`, `core.hooksPath`, aliases, `includeIf`)
    // must not influence these operations.
    c.env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_TERMINAL_PROMPT", "0");
    // Windows: no console window flashes up when a GUI front end (the
    // desktop) runs git; nothing on Unix.
    nanosb_platform::process::command_no_window(&mut c);
    // macOS: none of the caller's descriptors (a socket being made on
    // another thread) are handed to git.
    nanosb_platform::process::no_inherited_fds(&mut c);
    c
}

/// The host's own git directory for a sandbox's clone: the only way host git
/// works on one, see [`sandbox::clone_git`].
pub use sandbox::clone_git::{CloneGit, Place};
pub use sandbox::user_repo::UserRepo;

/// Where a host git command works.
#[derive(Clone, Copy)]
pub enum At<'a> {
    /// The user's own repository.
    Own(&'a UserRepo),
    /// A sandbox's clone.
    Clone(&'a CloneGit),
}

impl At<'_> {
    /// [`host_git`] there.
    pub fn git(&self) -> HostGit {
        let mut c = host_git();
        let secs = std::time::Duration::from_secs;
        // The user's own may take its time (a merge runs their checkout); one
        // that looks at a clone is asked for again and again.
        let (time, idle) = match self {
            At::Own(_) => (secs(600), secs(60)),
            At::Clone(_) => (secs(60), secs(10)),
        };
        match self {
            At::Own(dir) => {
                c.current_dir(dir.path());
            }
            At::Clone(clone) => {
                c.env("GIT_DIR", clone.git_dir())
                    .env("GIT_WORK_TREE", clone.work_tree())
                    .current_dir(clone.work_tree());
            }
        }
        HostGit {
            cmd: c,
            clone: match self {
                At::Own(_) => None,
                At::Clone(clone) => Some(clone.work_tree().to_path_buf()),
            },
            limits: Limits {
                time,
                idle,
                memory: 2 << 30,
                output: 64 << 20,
                cut_output: false,
            },
        }
    }
}

/// A host git command that is stopped when it takes too long, waits for ever or
/// needs too much: the files it reads are the agent's.
#[derive(Debug)]
pub struct HostGit {
    cmd: Command,
    clone: Option<PathBuf>,
    limits: Limits,
}

impl HostGit {
    pub fn arg(&mut self, arg: impl AsRef<OsStr>) -> &mut Self {
        self.cmd.arg(arg);
        self
    }

    pub fn args<S: AsRef<OsStr>>(&mut self, args: impl IntoIterator<Item = S>) -> &mut Self {
        self.cmd.args(args);
        self
    }

    pub fn env(&mut self, name: &str, value: impl AsRef<OsStr>) -> &mut Self {
        self.cmd.env(name, value);
        self
    }

    /// Run it. `Err` also when it was stopped, which says why.
    pub fn output(&mut self) -> std::io::Result<Output> {
        self.run(self.limits).map(|done| Output {
            status: done.status,
            stdout: done.stdout,
            stderr: done.stderr,
        })
    }

    /// Run it until it printed `max` bytes: those, and whether there was more.
    pub fn first(&mut self, max: u64) -> std::io::Result<Done> {
        self.run(Limits {
            output: max,
            cut_output: true,
            ..self.limits
        })
    }

    fn run(&mut self, limits: Limits) -> std::io::Result<Done> {
        let cmd = std::mem::replace(&mut self.cmd, Command::new(""));
        limited::run(cmd, Vec::new(), limits).map_err(|why| {
            let limit = !matches!(why, Stopped::Failed(_) | Stopped::Crashed);
            let why = format!("git: {why}");
            if let (Some(clone), true) = (&self.clone, limit) {
                sandbox::looks::hit_a_limit(clone, &why);
            }
            std::io::Error::other(why)
        })
    }
}

/// `program` in the user's repository with the user's own settings, which git
/// obeys: their identity, their remotes' credentials (`git push`, `gh`).
pub fn as_the_user(program: impl AsRef<OsStr>, repo: &UserRepo) -> Command {
    as_the_user_in(program, repo.path())
}

/// [`as_the_user`] in a folder that has no repository yet (`git clone`).
pub fn as_the_user_in(program: impl AsRef<OsStr>, dir: &std::path::Path) -> Command {
    let mut c = Command::new(program);
    nanosb_platform::process::command_no_window(&mut c);
    nanosb_platform::process::no_inherited_fds(&mut c);
    for name in ELSEWHERE {
        c.env_remove(name);
    }
    c.current_dir(dir);
    c
}

/// What makes git work on another repository than the folder's.
const ELSEWHERE: [&str; 6] = [
    "GIT_DIR",
    "GIT_WORK_TREE",
    "GIT_INDEX_FILE",
    "GIT_COMMON_DIR",
    "GIT_OBJECT_DIRECTORY",
    "GIT_ALTERNATE_OBJECT_DIRECTORIES",
];

/// Whether git takes `name` for a branch's.
pub fn is_branch_name(name: &str) -> bool {
    !name.starts_with('-') && sandbox::user_repo::is_ref_name(&format!("refs/heads/{name}"))
}

/// `git status` and `git diff` with this never run git in a repository inside
/// the clone (a submodule), whose settings the agent wrote too.
pub const NO_SUBMODULES: &str = "--ignore-submodules=all";

/// Namespaced ref that a sandbox's changes are fetched to in the source repo.
///
/// Example: `clone_namespaced_ref("sb-abc123")` → `refs/nanosb/sb-abc123`.
pub fn clone_namespaced_ref(sandbox_id: &str) -> String {
    format!("refs/nanosb/{}", sandbox_id)
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;
    use tempfile::TempDir;

    // ── host_git() ──────────────────────────────────────────────────────────

    #[test]
    fn host_git_runs_git_console_less() {
        // `command_no_window` (CREATE_NO_WINDOW on Windows) keeps git usable:
        // it runs and its output is read as before.
        let out = host_git().arg("--version").output().unwrap();
        assert!(out.status.success(), "{out:?}");
        assert!(
            String::from_utf8_lossy(&out.stdout).starts_with("git version"),
            "{out:?}"
        );
    }

    #[test]
    fn host_git_contains_fsmonitor_false() {
        let cmd = host_git();
        let args: Vec<&str> = cmd.get_args().map(|a| a.to_str().unwrap()).collect();
        let idx = args.iter().position(|a| *a == "core.fsmonitor=false");
        assert!(
            idx.is_some(),
            "expected core.fsmonitor=false in args: {args:?}"
        );
    }

    #[test]
    fn host_git_contains_hooks_path_dev_null() {
        let cmd = host_git();
        let args: Vec<&str> = cmd.get_args().map(|a| a.to_str().unwrap()).collect();
        let idx = args.iter().position(|a| *a == "core.hooksPath=/dev/null");
        assert!(
            idx.is_some(),
            "expected core.hooksPath=/dev/null in args: {args:?}"
        );
    }

    #[test]
    fn host_git_contains_no_optional_locks() {
        let cmd = host_git();
        let args: Vec<&str> = cmd.get_args().map(|a| a.to_str().unwrap()).collect();
        assert!(
            args.contains(&"--no-optional-locks"),
            "expected --no-optional-locks in args: {args:?}"
        );
    }

    #[test]
    fn host_git_neutralizes_extra_vectors() {
        let cmd = host_git();
        let args: Vec<&str> = cmd.get_args().map(|a| a.to_str().unwrap()).collect();
        for needle in [
            "credential.helper=",
            "protocol.ext.allow=never",
            "gpg.program=false",
            "merge.verifySignatures=false",
        ] {
            assert!(args.contains(&needle), "expected {needle} in args");
        }
    }

    #[test]
    fn host_git_ignores_host_git_config() {
        let cmd = host_git();
        let envs: Vec<(String, String)> = cmd
            .get_envs()
            .map(|(k, v)| {
                (
                    k.to_string_lossy().to_string(),
                    v.map(|v| v.to_string_lossy().to_string())
                        .unwrap_or_default(),
                )
            })
            .collect();
        assert!(envs
            .iter()
            .any(|(k, v)| k == "GIT_CONFIG_NOSYSTEM" && v == "1"));
        assert!(envs
            .iter()
            .any(|(k, v)| k == "GIT_CONFIG_GLOBAL" && v == "/dev/null"));
        assert!(envs.iter().any(|(k, _)| k == "GIT_TERMINAL_PROMPT"));
    }

    // ── clone_namespaced_ref() ──────────────────────────────────────────────

    #[test]
    fn clone_namespaced_ref_format() {
        assert_eq!(clone_namespaced_ref("sb-abc"), "refs/nanosb/sb-abc");
    }

    // ── diff hardening: a clone-local textconv driver cannot execute ─────────

    #[test]
    fn diff_no_textconv_blocks_driver_execution() {
        let tmp = TempDir::new().unwrap();
        let repo = tmp.path().join("r");
        let marker = tmp.path().join("PWNED");
        std::fs::create_dir_all(&repo).unwrap();

        let run = |args: &[&str]| {
            std::process::Command::new("git")
                .args(args)
                .current_dir(&repo)
                .output()
                .unwrap()
        };
        run(&["init", "-q"]);
        run(&["config", "user.email", "a@b.c"]);
        run(&["config", "user.name", "t"]);
        std::fs::write(repo.join("f.bin"), b"x\0y").unwrap();
        std::fs::write(repo.join(".gitattributes"), "*.bin diff=custom\n").unwrap();
        let driver = tmp.path().join("driver.sh");
        // Forward slashes: Git for Windows runs the driver with its sh.
        let sh_path = |p: &Path| p.display().to_string().replace('\\', "/");
        std::fs::write(
            &driver,
            format!("#!/bin/sh\ntouch '{}'\ncat \"$1\"\n", sh_path(&marker)),
        )
        .unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mut perm = std::fs::metadata(&driver).unwrap().permissions();
            perm.set_mode(0o755);
            std::fs::set_permissions(&driver, perm).unwrap();
        }
        run(&["add", "-A"]);
        run(&["commit", "-qm", "init"]);
        run(&["config", "diff.custom.textconv", &sh_path(&driver)]);
        std::fs::write(repo.join("f.bin"), b"x\0z").unwrap();

        // Baseline: plain `git diff` runs the driver (proves the test can fail).
        let _ = run(&["diff", "f.bin"]);
        assert!(marker.exists(), "baseline textconv did not execute");
        std::fs::remove_file(&marker).unwrap();

        // The flags handle_diff uses must prevent execution.
        let out = run(&["diff", "--no-ext-diff", "--no-textconv", "f.bin"]);
        assert!(out.status.success());
        assert!(
            !marker.exists(),
            "textconv driver executed despite --no-textconv"
        );
    }

    // ── a clone's own settings ───────────────────────────────────────────────

    /// A program the clone's `.git/config` names for the content of files, in
    /// it or in a repository inside it, never runs on the host.
    #[cfg(unix)]
    #[test]
    fn a_clones_settings_run_nothing() {
        let tmp = TempDir::new().unwrap();
        let marker = tmp.path().join("ran");
        let git = |dir: &Path, args: &[&str]| {
            let out = Command::new("git")
                .args(["-c", "user.name=t", "-c", "user.email=t@t"])
                .args(["-c", "protocol.file.allow=always"])
                .args(args)
                .current_dir(dir)
                .output()
                .unwrap();
            assert!(out.status.success(), "git {args:?}: {out:?}");
        };
        let repo = |name: &str| {
            let dir = tmp.path().join(name);
            std::fs::create_dir(&dir).unwrap();
            git(&dir, &["init", "-q", "-b", "main"]);
            std::fs::write(dir.join(".gitattributes"), "* filter=x\n").unwrap();
            std::fs::write(dir.join("f"), "one").unwrap();
            git(&dir, &["add", "."]);
            git(&dir, &["commit", "-qm", "init"]);
            dir
        };
        let (clone, other) = (repo("clone"), repo("other"));
        let from = other.display().to_string();
        git(&clone, &["submodule", "add", "-q", &from, "sub"]);
        git(&clone, &["commit", "-qm", "sub"]);
        let run = format!("touch '{}'; cat", marker.display());
        for dir in [clone.clone(), clone.join("sub")] {
            git(&dir, &["config", "filter.x.clean", &run]);
            // The same size: only the content tells.
            std::fs::write(dir.join("f"), "two").unwrap();
        }

        let own = CloneGit::open(&clone).unwrap();
        let status = At::Clone(&own)
            .git()
            .args(["status", "--porcelain", NO_SUBMODULES])
            .output()
            .unwrap();
        assert_eq!(String::from_utf8_lossy(&status.stdout), " M f\n");
        let diff = At::Clone(&own)
            .git()
            .args(["diff", "--name-only", NO_SUBMODULES, "HEAD"])
            .output()
            .unwrap();
        assert_eq!(String::from_utf8_lossy(&diff.stdout), "f\n");
        assert!(!marker.exists());
        // Which it does where the clone's own settings are read.
        let _ = At::Own(&UserRepo::of(&clone, None).unwrap())
            .git()
            .args(["status"])
            .output();
        assert!(marker.exists(), "the test can't fail");
    }
}
