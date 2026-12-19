//! Whose identity a request runs with.
//!
//! The agent of a disk root stays root (`boot`), so what it does for the host
//! is dropped to the workload user per request: a command gets the uid, gid
//! and home (`Proc::spawn`), a file operation the file-system ids of its
//! thread ([`FsIds`]). The rule is `workload_user::runs_as_workload`.

use std::sync::OnceLock;

use exec_agent::workload_user::{parse_workload_user, runs_as_workload, WORKLOAD_USER_FILE};

/// The workload user's `(uid, gid)`.
pub type Ids = (u32, u32);

static DEFAULT: OnceLock<Ids> = OnceLock::new();

/// Serve as the workload user `ids` unless a request asks otherwise (see
/// `workload_user::serves_as_workload`). Called once, before serving.
#[cfg(target_os = "linux")]
pub fn serve_as(ids: Ids) {
    let _ = DEFAULT.set(ids);
}

/// The ids an exec request runs with; `None` is the agent's own identity.
pub fn for_exec(workload_user: bool, agent_identity: bool) -> Option<Ids> {
    let default = DEFAULT.get().copied();
    if !runs_as_workload(default.is_some(), workload_user, agent_identity)
        || unsafe { libc::geteuid() } != 0
    {
        // An agent that is not root is the workload user already.
        return None;
    }
    default.or_else(|| {
        // None recorded: no workload user is configured, the workload is root.
        std::fs::read_to_string(WORKLOAD_USER_FILE)
            .ok()
            .and_then(|body| parse_workload_user(&body))
    })
}

/// The ids a file operation runs with.
pub fn for_fs() -> Option<Ids> {
    for_exec(false, false)
}

/// While it lives, this thread touches files as the given user: what it
/// creates (files, a PTY, pipes) is that user's, and the kernel checks
/// permissions as for that user. The process ids stay, so it can switch back.
/// A thread started meanwhile inherits the switch: start none.
pub struct FsIds {
    #[cfg(target_os = "linux")]
    groups: Option<Vec<libc::gid_t>>,
}

impl FsIds {
    /// Switch this thread to `ids` (`None`: stay as it is). On an error
    /// nothing is switched.
    #[cfg(target_os = "linux")]
    pub fn enter(ids: Option<Ids>) -> Result<FsIds, String> {
        let Some((uid, gid)) = ids else {
            return Ok(FsIds { groups: None });
        };
        let err = |what: &str| format!("{what}: {}", std::io::Error::last_os_error());
        let n = unsafe { libc::getgroups(0, std::ptr::null_mut()) };
        let mut groups = vec![0 as libc::gid_t; n.max(0) as usize];
        if n < 0 || unsafe { libc::getgroups(n, groups.as_mut_ptr()) } < 0 {
            return Err(err("getgroups"));
        }
        // Dropped on an early return: that restores what was changed.
        let guard = FsIds {
            groups: Some(groups),
        };
        set_thread_groups(&[]).map_err(|e| format!("setgroups: {e}"))?;
        unsafe {
            libc::setfsgid(gid);
            libc::setfsuid(uid);
            // They report no error; an invalid id reads the current one back.
            if libc::setfsgid(u32::MAX) as u32 != gid || libc::setfsuid(u32::MAX) as u32 != uid {
                return Err(format!("cannot act as uid {uid} gid {gid}"));
            }
        }
        Ok(guard)
    }

    #[cfg(not(target_os = "linux"))]
    pub fn enter(_ids: Option<Ids>) -> Result<FsIds, String> {
        Ok(FsIds {})
    }
}

#[cfg(target_os = "linux")]
impl Drop for FsIds {
    fn drop(&mut self) {
        if let Some(groups) = self.groups.take() {
            unsafe {
                libc::setfsuid(libc::geteuid());
                libc::setfsgid(libc::getegid());
            }
            let _ = set_thread_groups(&groups);
        }
    }
}

/// `setgroups` for the calling thread only: libc's applies to every thread of
/// the process, which would change the other connections' identity.
#[cfg(target_os = "linux")]
fn set_thread_groups(groups: &[libc::gid_t]) -> std::io::Result<()> {
    let rc = unsafe { libc::syscall(libc::SYS_setgroups, groups.len(), groups.as_ptr()) };
    if rc != 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(())
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;
    use std::os::unix::fs::MetadataExt;

    /// As root (the guest tests): a file made meanwhile is the user's, a
    /// root-only file is refused, another thread is untouched, and the
    /// thread is root again afterwards.
    #[test]
    fn file_operations_run_as_the_user_on_this_thread_only() {
        if unsafe { libc::geteuid() } != 0 {
            assert!(for_exec(true, false).is_none());
            return;
        }
        let d = std::env::temp_dir().join(format!("nsb-fsids-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        std::os::unix::fs::chown(&d, Some(4242), Some(4243)).unwrap();
        let secret = d.join("secret");
        std::fs::write(&secret, "x").unwrap();
        std::fs::set_permissions(&secret, std::os::unix::fs::PermissionsExt::from_mode(0o600))
            .unwrap();
        // Started first: a new thread inherits its creator's ids.
        let (go, wait) = std::sync::mpsc::channel::<()>();
        let s2 = secret.clone();
        let other = std::thread::spawn(move || {
            wait.recv().unwrap();
            std::fs::read(s2).is_ok()
        });
        {
            let _ids = FsIds::enter(Some((4242, 4243))).unwrap();
            let f = d.join("mine");
            std::fs::write(&f, "y").unwrap();
            let m = std::fs::metadata(&f).unwrap();
            assert_eq!((m.uid(), m.gid()), (4242, 4243));
            assert!(std::fs::read(&secret).is_err());
            go.send(()).unwrap();
            assert!(other.join().unwrap());
        }
        assert_eq!(std::fs::read(&secret).unwrap(), b"x");
        let f = d.join("roots");
        std::fs::write(&f, "z").unwrap();
        assert_eq!(std::fs::metadata(&f).unwrap().uid(), 0);
        let _ = std::fs::remove_dir_all(&d);
    }
}
