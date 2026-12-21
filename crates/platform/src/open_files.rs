//! How many files this process may have open.
//!
//! The VM process has a file open for each one that a program of the guest has open in a
//! share, on Linux for each one the guest knows. An app that macOS starts gets 256.

/// With fewer, a big project can run out of them.
pub const ENOUGH: u64 = if cfg!(target_os = "macos") {
    10_240
} else {
    65_536
};

/// Raise the limit of this process to the most it may have, for its children too, and
/// return that. `None` where there is no such limit (Windows), or it is not known.
pub fn raise() -> Option<u64> {
    imp::raise()
}

/// What [`raise`] reaches here, tried out and put back.
pub fn most() -> Option<u64> {
    imp::most()
}

/// What to say when that is too few.
pub fn too_few(limit: u64) -> Option<String> {
    (limit < ENOUGH).then(|| {
        format!(
            "This computer lets the runtime open {limit} files at once. A big project may \
             need more, and its programs then say \"Too many open files\"."
        )
    })
}

#[cfg(windows)]
mod imp {
    pub fn raise() -> Option<u64> {
        None
    }

    pub fn most() -> Option<u64> {
        None
    }
}

#[cfg(unix)]
mod imp {
    use std::io;

    fn get() -> io::Result<libc::rlimit> {
        let mut limit = libc::rlimit {
            rlim_cur: 0,
            rlim_max: 0,
        };
        // SAFETY: it only writes to `limit`.
        match unsafe { libc::getrlimit(libc::RLIMIT_NOFILE, &mut limit) } {
            0 => Ok(limit),
            _ => Err(io::Error::last_os_error()),
        }
    }

    /// The hard limit, and on macOS no more than the kernel gives one process: it refuses
    /// a limit above that, also when the hard one is "unlimited".
    fn reachable(limit: &libc::rlimit) -> libc::rlim_t {
        limit.rlim_max.min(per_process().unwrap_or(limit.rlim_max))
    }

    #[cfg(target_os = "macos")]
    fn per_process() -> Option<libc::rlim_t> {
        let mut n: libc::c_int = 0;
        let mut len = std::mem::size_of_val(&n);
        // SAFETY: it writes at most `len` bytes to `n`.
        let res = unsafe {
            libc::sysctlbyname(
                c"kern.maxfilesperproc".as_ptr(),
                (&mut n as *mut libc::c_int).cast(),
                &mut len,
                std::ptr::null_mut(),
                0,
            )
        };
        libc::rlim_t::try_from(n)
            .ok()
            .filter(|n| res == 0 && *n > 0)
    }

    #[cfg(not(target_os = "macos"))]
    fn per_process() -> Option<libc::rlim_t> {
        None
    }

    pub fn most() -> Option<u64> {
        let before = get().ok()?;
        let most = raise();
        // SAFETY: it only reads `before`, which was the limit.
        unsafe { libc::setrlimit(libc::RLIMIT_NOFILE, &before) };
        most
    }

    pub fn raise() -> Option<u64> {
        let limit = get().ok()?;
        let most = reachable(&limit);
        if limit.rlim_cur >= most {
            return Some(limit.rlim_cur);
        }
        let more = libc::rlimit {
            rlim_cur: most,
            ..limit
        };
        // SAFETY: it only reads `more`.
        match unsafe { libc::setrlimit(libc::RLIMIT_NOFILE, &more) } {
            0 => Some(most),
            _ => {
                let e = io::Error::last_os_error();
                eprintln!(
                    "nanosb: cannot raise the limit of open files from {} to {most}: {e}",
                    limit.rlim_cur
                );
                Some(limit.rlim_cur)
            }
        }
    }

    #[cfg(test)]
    mod tests {
        use std::os::unix::process::CommandExt;
        use std::process::Command;

        /// In a child process: the limit is that of the whole process.
        #[test]
        fn the_soft_limit_goes_up_to_the_hard_one() {
            const CHILD: &str = "NANOSB_TEST_OPEN_FILES";
            if let Some(hard) = std::env::var_os(CHILD) {
                let hard: u64 = hard.to_str().unwrap().parse().unwrap();
                assert_eq!(super::get().unwrap().rlim_cur, 256);
                assert_eq!(super::most(), Some(hard));
                assert_eq!(super::get().unwrap().rlim_cur, 256);
                assert_eq!(super::raise(), Some(hard));
                assert_eq!(super::get().unwrap().rlim_cur, hard);
                assert_eq!(super::raise(), Some(hard));
                return;
            }
            let own = super::get().unwrap();
            for hard in [600, own.rlim_max] {
                let limit = libc::rlimit {
                    rlim_cur: 256,
                    rlim_max: hard,
                };
                let most = super::reachable(&limit);
                let mut cmd = Command::new(std::env::current_exe().unwrap());
                let name = std::thread::current().name().unwrap().to_owned();
                cmd.args(["--exact", &name]).env(CHILD, most.to_string());
                // SAFETY: only a system call between fork and exec.
                unsafe {
                    cmd.pre_exec(move || match libc::setrlimit(libc::RLIMIT_NOFILE, &limit) {
                        0 => Ok(()),
                        _ => Err(std::io::Error::last_os_error()),
                    });
                }
                assert!(cmd.output().unwrap().status.success(), "hard limit {hard}");
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_low_limit_is_said_with_its_number() {
        assert!(too_few(4096).unwrap().contains(" 4096 files"));
        assert_eq!(too_few(ENOUGH), None);
    }
}
