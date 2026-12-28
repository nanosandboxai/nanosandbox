//! `exec-agent boot --folder`: a root that is a folder of the host, with disks that
//! must be mounted before the workload runs.
//!
//! On a folder root the guest init starts the exec agent beside the workload, so the
//! workload may run before the agent has mounted anything. With a volume the init
//! starts this instead of the workload. It starts the agent, waits until everything
//! is mounted, and becomes the workload, in the process the init made for it: exit
//! code, signals, stdio and terminal stay the init's business. The agent is no
//! child of the workload but the init's, as it is otherwise.
//!
//! What cannot be mounted ends the boot: the reason goes to the host beside the sign
//! that the workload ran ([`runtime_config::WORKLOAD_RAN_ENV`]).

use std::ffi::OsStr;
use std::fs::File;
use std::io::{self, Read, Write};
use std::os::fd::{AsRawFd, FromRawFd};
use std::path::{Path, PathBuf};

use exec_agent::tree::{Tree, User};
use exec_agent::workload_user::{serves_as_workload, WORKLOAD_USER_FILE};

use crate::boot::linux::{exec_workload, program_runs, tell_failure, Ran, WorkloadUser};
use crate::boot::{BootArgs, EXIT_SETUP_FAILED};
use crate::{diag, home};

/// The first byte the agent sends once everything is mounted; else it sends the reason.
const READY: u8 = 0;

/// Entry point. Never returns.
pub fn main(a: &BootArgs) -> ! {
    let fail = |why: &str| -> ! {
        diag(&format!("exec-agent boot: {why}"));
        tell_failure(None, why);
        std::process::exit(EXIT_SETUP_FAILED)
    };
    let user = match a.user.as_deref().map(ids).transpose() {
        Ok(user) => user,
        Err(why) => fail(&why),
    };
    init_env(a);
    let Some(program) = a.command.first() else {
        // The agent is the workload.
        let docker = match prepare(a, user) {
            Ok(docker) => docker,
            Err(why) => fail(&why),
        };
        let ran = Ran::open(None);
        let docker_on = docker.as_ref().is_some_and(|d| d.enabled);
        crate::identity::configure(user, serves_as_workload(false, docker_on));
        if let Some(home) = &a.home {
            std::env::set_var("HOME", home);
        }
        if let Some(mut ran) = ran {
            ran.set(true);
        }
        crate::start_docker(docker);
        // (`parse_with` lets nothing through that has neither.)
        let port = a.port.unwrap_or_default();
        if let Err(e) = crate::serve_forever(port, || true) {
            diag(&format!("exec-agent: {e}"));
        }
        std::process::exit(1)
    };
    std::env::set_var("KRUN_INIT", program);
    let workload_pipe = match start_agent(a, user) {
        Ok(pipe) => pipe,
        Err(why) => fail(&why),
    };
    std::env::remove_var(runtime_config::DOCKER_AUTH_ENV);
    // The init entered it before the volumes were there: that was the folder below.
    let _ = std::env::set_current_dir("/");
    if let Some(dir) = workdir() {
        // As in the init, the workload runs in `/` where this fails.
        let _ = std::env::set_current_dir(dir);
    }
    let ran = Ran::open(None);
    let user = user.map(|(uid, gid)| WorkloadUser { uid, gid });
    std::process::exit(exec_workload(
        &a.command,
        user.as_ref(),
        ran,
        Some(workload_pipe),
        true,
    ))
}

/// `UID[:GID]`. Without a group the init leaves the process in root's.
fn ids(spec: &str) -> Result<(u32, u32), String> {
    let (uid, gid) = spec.split_once(':').unwrap_or((spec, "0"));
    match (uid.parse(), gid.parse()) {
        (Ok(uid), Ok(gid)) => Ok((uid, gid)),
        _ => Err(format!("bad --user {spec:?}")),
    }
}

/// The variables the init has for a workload it starts itself. The host does not
/// give them to it here, or it would drop to the user, or start an agent, too early.
fn init_env(a: &BootArgs) {
    if a.user.is_some() {
        std::env::set_var("KRUN_CONFIG", WORKLOAD_USER_FILE);
    }
    if let Some(home) = &a.home {
        std::env::set_var("KRUN_HOME", home);
    }
    if let (Some(port), false, Some(agent)) =
        (a.port, a.command.is_empty(), std::env::args().next())
    {
        std::env::set_var("KRUN_EXEC_AGENT", format!("{agent}:{port}"));
    }
}

fn workdir() -> Option<PathBuf> {
    let dir = PathBuf::from(std::env::var_os("KRUN_WORKDIR")?);
    dir.is_absolute().then_some(dir)
}

/// Mount everything and enter the working directory. The Docker config to start with.
fn prepare(
    a: &BootArgs,
    user: Option<(u32, u32)>,
) -> Result<Option<runtime_config::DockerConfig>, String> {
    // Without the list nobody would notice that a volume is missing.
    let plans = std::env::var("NANOSB_MOUNTS")
        .map_err(|_| "the list of its mounts did not reach the guest".to_string())?;
    serde_json::from_str::<Vec<crate::MountPlan>>(&plans)
        .map_err(|e| format!("the list of its mounts cannot be read: {e}"))?;
    if user.is_some() {
        // As the init does: the workload must not choose who it is for the agent.
        let closed =
            std::os::unix::fs::chown(WORKLOAD_USER_FILE, Some(0), Some(0)).and_then(|()| {
                use std::os::unix::fs::PermissionsExt;
                std::fs::set_permissions(WORKLOAD_USER_FILE, PermissionsExt::from_mode(0o444))
            });
        if let Err(e) = closed {
            diag(&format!("exec-agent: {WORKLOAD_USER_FILE}: {e}"));
        }
    }
    let user = user.map(|(uid, gid)| User {
        uid,
        gid,
        home: a.home.as_ref().map(|h| {
            // Its real path, as the walk to a mount finds it.
            std::fs::canonicalize(h).unwrap_or_else(|_| h.into())
        }),
    });
    let mut tree = Tree::open(Path::new("/"), None, user, crate::notice)
        .map_err(|e| format!("open /: {e}"))?;
    tree.folder = true;
    let docker = crate::apply_startup_config(&tree)?.docker;
    let _ = std::env::set_current_dir("/");
    if let Some(dir) = workdir() {
        // A volume may hide the one that the host made.
        if std::env::set_current_dir(&dir).is_err() {
            if let Err(e) = home::enter_workdir(&tree, &dir) {
                crate::notice(&format!(
                    "the working directory {} is not used: {e}",
                    dir.display()
                ));
            }
        }
    }
    Ok(docker)
}

/// Start the agent and wait until it has mounted everything. Returns the end of a pipe
/// that the exec of the workload's program closes: only then the agent answers.
fn start_agent(a: &BootArgs, user: Option<(u32, u32)>) -> Result<File, String> {
    let failed = |e: io::Error| format!("start the guest agent: {e}");
    let (mut told, tell) = pipe().map_err(failed)?;
    let (program, workload) = pipe().map_err(failed)?;
    // Forked twice, so that the agent is the init's child: the workload may wait for
    // all of its own.
    // SAFETY: this process has one thread.
    match unsafe { libc::fork() } {
        0 => match unsafe { libc::fork() } {
            0 => {
                drop((told, workload));
                std::process::exit(agent(a, user, tell, program))
            }
            // SAFETY: ends this process alone.
            pid => unsafe { libc::_exit((pid < 0).into()) },
        },
        pid if pid < 0 => return Err(failed(io::Error::last_os_error())),
        pid => {
            let mut status = 0;
            // SAFETY: `status` is written alone.
            while unsafe { libc::waitpid(pid, &mut status, 0) } < 0 {
                let e = io::Error::last_os_error();
                if e.kind() != io::ErrorKind::Interrupted {
                    return Err(failed(e));
                }
            }
        }
    }
    drop((tell, program));
    let mut said = Vec::new();
    told.read_to_end(&mut said).map_err(failed)?;
    match said.as_slice() {
        [READY] => Ok(workload),
        [] => Err("the guest agent ended before everything was mounted".into()),
        why => Err(String::from_utf8_lossy(why).into_owned()),
    }
}

/// The agent's process: apart from the workload's session and stdio, as the init starts it.
fn agent(a: &BootArgs, user: Option<(u32, u32)>, mut tell: File, program: File) -> i32 {
    // SAFETY: no arguments.
    unsafe { libc::setsid() };
    std::env::remove_var(runtime_config::WORKLOAD_RAN_ENV);
    match File::options().read(true).write(true).open("/dev/null") {
        Ok(null) => {
            for fd in 0..3 {
                // SAFETY: both are descriptors of this process.
                unsafe { libc::dup2(null.as_raw_fd(), fd) };
            }
        }
        Err(e) => diag(&format!("exec-agent: /dev/null: {e}")),
    }
    let docker = match prepare(a, user) {
        Ok(docker) => docker,
        Err(why) => {
            let _ = tell.write_all(why.as_bytes());
            return 1;
        }
    };
    let _ = std::env::set_current_dir("/");
    if tell.write_all(&[READY]).is_err() {
        return 1;
    }
    drop(tell);
    let Some(port) = a.port else { return 0 };
    crate::start_docker(docker);
    if let Err(e) = crate::serve_forever(port, || program_runs(program)) {
        diag(&format!("exec-agent: {e}"));
    }
    1
}

fn pipe() -> io::Result<(File, File)> {
    let mut fds = [0; 2];
    // SAFETY: there is room for two; both are this process's own then.
    match unsafe { libc::pipe2(fds.as_mut_ptr(), libc::O_CLOEXEC) } {
        0 => Ok(unsafe { (File::from_raw_fd(fds[0]), File::from_raw_fd(fds[1])) }),
        _ => Err(io::Error::last_os_error()),
    }
}

/// The file that `execvp` runs for `name`.
pub fn find_program(name: &str) -> Option<PathBuf> {
    find_in(name, &std::env::var_os("PATH")?)
}

fn find_in(name: &str, path: &OsStr) -> Option<PathBuf> {
    use std::os::unix::ffi::OsStrExt;
    if name.contains('/') {
        return Some(name.into());
    }
    std::env::split_paths(path)
        .map(|dir| dir.join(name))
        .find(|file| {
            let runs = std::ffi::CString::new(file.as_os_str().as_bytes())
                // SAFETY: the string ends with NUL.
                .is_ok_and(|c| unsafe { libc::access(c.as_ptr(), libc::X_OK) } == 0);
            runs && file.is_file()
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_user_is_numbers() {
        assert_eq!(ids("1000:20"), Ok((1000, 20)));
        assert_eq!(ids("1000"), Ok((1000, 0)));
        for bad in ["dev", "1000:staff", "", ":5", "1:2:3"] {
            assert!(ids(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn a_program_is_found_as_execvp_does() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("nsb-find-{}", std::process::id()));
        for (d, mode) in [("a", 0o644), ("b", 0o755)] {
            std::fs::create_dir_all(dir.join(d)).unwrap();
            let file = dir.join(d).join("tool");
            std::fs::write(&file, "echo hi").unwrap();
            std::fs::set_permissions(&file, std::fs::Permissions::from_mode(mode)).unwrap();
        }
        let path = std::env::join_paths([dir.join("a"), dir.join("b")]).unwrap();
        assert_eq!(find_in("tool", &path), Some(dir.join("b/tool")));
        assert_eq!(find_in("none", &path), None);
        assert_eq!(find_in("./tool", &path), Some("./tool".into()));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
