//! A program in a Unix pseudoterminal, its screen kept by a vt100 parser: the
//! part of `win_conpty::ConPty` that the suite uses.

use std::ffi::OsStr;
use std::fs::File;
use std::io::{Read, Write};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Child, Command};
use std::sync::{Arc, Mutex};
use std::time::Duration;

pub struct Pty {
    child: Mutex<Child>,
    master: Mutex<File>,
    parser: Arc<Mutex<vt100::Parser>>,
}

impl Pty {
    pub fn spawn(
        program: &Path,
        args: &[&str],
        cwd: &Path,
        env: &[(&str, &OsStr)],
        cols: u16,
        rows: u16,
    ) -> Self {
        let (mut master, mut slave) = (-1, -1);
        let mut size = libc::winsize {
            ws_row: rows,
            ws_col: cols,
            ws_xpixel: 0,
            ws_ypixel: 0,
        };
        // SAFETY: every pointer is to a live value; the name is not asked for.
        let rc = unsafe {
            libc::openpty(
                &mut master,
                &mut slave,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                // (`*mut` on macOS, `*const` on Linux.)
                std::ptr::addr_of_mut!(size),
            )
        };
        assert_eq!(rc, 0, "openpty: {}", std::io::Error::last_os_error());
        // SAFETY: `openpty` gave both, and nothing else owns them.
        let (master, slave) = unsafe { (File::from_raw_fd(master), OwnedFd::from_raw_fd(slave)) };
        // The child does not get the master, or it would never see it closed.
        // SAFETY: a flag of a descriptor that is open.
        unsafe { libc::fcntl(master.as_raw_fd(), libc::F_SETFD, libc::FD_CLOEXEC) };
        let mut cmd = Command::new(program);
        cmd.args(args)
            .current_dir(cwd)
            .env("TERM", "xterm-256color")
            .envs(env.iter().copied())
            .stdin(slave.try_clone().unwrap())
            .stdout(slave.try_clone().unwrap())
            .stderr(slave);
        // SAFETY: both calls are async-signal-safe; the terminal is stdin.
        unsafe {
            cmd.pre_exec(|| {
                if libc::setsid() < 0 || libc::ioctl(0, libc::TIOCSCTTY as _, 0) < 0 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            })
        };
        let child = cmd
            .spawn()
            .unwrap_or_else(|e| panic!("{}: {e}", program.display()));
        let parser = Arc::new(Mutex::new(vt100::Parser::new(rows, cols, 0)));
        let (screen, mut output) = (parser.clone(), master.try_clone().unwrap());
        std::thread::spawn(move || {
            let mut buf = [0; 16384];
            // An error is the end: the program closed its side.
            while let Ok(n @ 1..) = output.read(&mut buf) {
                screen.lock().unwrap().process(&buf[..n]);
            }
        });
        Self {
            child: Mutex::new(child),
            master: Mutex::new(master),
            parser,
        }
    }

    pub fn send(&self, bytes: &[u8]) {
        // A program that ended reads no more; its screen says so.
        let _ = self.master.lock().unwrap().write_all(bytes);
    }

    pub fn type_line(&self, line: &str) {
        for c in line.chars() {
            self.send(c.encode_utf8(&mut [0; 4]).as_bytes());
            std::thread::sleep(Duration::from_millis(15));
        }
        std::thread::sleep(Duration::from_millis(50));
        self.send(b"\r");
    }

    pub fn screen(&self) -> String {
        self.parser.lock().unwrap().screen().contents()
    }

    pub fn alternate_screen(&self) -> bool {
        self.parser.lock().unwrap().screen().alternate_screen()
    }

    pub fn exit_code(&self) -> Option<u32> {
        let status = self.child.lock().unwrap().try_wait().unwrap()?;
        Some(status.code().unwrap_or(-1) as u32)
    }
}

impl Drop for Pty {
    fn drop(&mut self) {
        let mut child = self.child.lock().unwrap();
        let _ = child.kill();
        let _ = child.wait();
    }
}
