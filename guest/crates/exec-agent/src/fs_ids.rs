//! Touching files as another user, one thread at a time.

/// A user's `(uid, gid)`.
pub type Ids = (u32, u32);

/// While it lives, this thread touches files as the given user: what it
/// creates (files, a PTY, pipes) is that user's, and the kernel checks
/// permissions as for that user. The process ids stay, so it can switch back.
/// A thread started meanwhile inherits the switch: start none.
pub struct FsIds {
    groups: Option<Vec<libc::gid_t>>,
}

impl FsIds {
    /// Switch this thread to `ids` (`None`: stay as it is). On an error
    /// nothing is switched.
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
}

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
fn set_thread_groups(groups: &[libc::gid_t]) -> std::io::Result<()> {
    let rc = unsafe { libc::syscall(libc::SYS_setgroups, groups.len(), groups.as_ptr()) };
    if rc != 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::MetadataExt;

    /// A file made meanwhile is the user's, a root-only file is refused,
    /// another thread is untouched, and the thread is root again afterwards.
    /// Needs root: CI and `scripts/guest-test.sh` run it as root.
    #[test]
    fn file_operations_run_as_the_user_on_this_thread_only() {
        if !crate::root_test("file_operations_run_as_the_user_on_this_thread_only") {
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
