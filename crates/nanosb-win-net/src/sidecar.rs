//! The gvproxy process: start, wait for its sockets, stop.

use std::net::{SocketAddr, TcpListener};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use crate::api::{ApiClient, Forward, Protocol};
use crate::{unix_url, Error, Result, Scope};

/// How to start one gvproxy.
#[derive(Debug, Clone)]
pub struct GvproxyConfig {
    /// `gvproxy.exe` (from `deps-windows-amd64.zip`).
    pub exe: PathBuf,
    /// Private, per-sandbox directory for the two sockets and the log. It
    /// should be user-only (the sandbox directory under `NANOSB_HOME`).
    pub dir: PathBuf,
    /// gvproxy `-debug` logging.
    pub debug: bool,
    /// Where the guest's outbound traffic may go.
    pub scope: Scope,
    /// Wait this long for the sockets to appear.
    pub start_timeout: Duration,
}

impl GvproxyConfig {
    pub fn new(exe: impl Into<PathBuf>, dir: impl Into<PathBuf>) -> Self {
        Self {
            exe: exe.into(),
            dir: dir.into(),
            debug: false,
            scope: Scope::Any,
            start_timeout: Duration::from_secs(15),
        }
    }
}

/// A running gvproxy. Dropping it stops the process.
#[derive(Debug)]
pub struct Gvproxy {
    child: Child,
    #[cfg(windows)]
    _job: job::Job,
    vm_link: PathBuf,
    api: ApiClient,
    log: PathBuf,
}

impl Gvproxy {
    /// Start gvproxy and wait until both of its sockets exist.
    pub fn start(cfg: &GvproxyConfig) -> Result<Self> {
        if !cfg.exe.is_file() {
            return Err(Error::NotFound(cfg.exe.clone()));
        }
        std::fs::create_dir_all(&cfg.dir)?;
        let vm_link = cfg.dir.join("gvproxy-vm.sock");
        let api_sock = cfg.dir.join("gvproxy-api.sock");
        let log = cfg.dir.join("gvproxy.log");
        for p in [&vm_link, &api_sock] {
            match std::fs::remove_file(p) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e.into()),
                _ => {}
            }
        }
        let logf = std::fs::File::create(&log)?;
        let mut cmd = Command::new(&cfg.exe);
        cmd.args(args(&vm_link, &api_sock, cfg.debug, cfg.scope))
            // Go resolves the drive-relative unix:// paths on the current drive.
            .current_dir(&cfg.dir)
            .stdin(Stdio::null())
            .stdout(logf.try_clone()?)
            .stderr(logf);
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            cmd.creation_flags(CREATE_NO_WINDOW);
        }
        // Create the job before the child so there is no window in which the
        // child can outlive us unowned.
        #[cfg(windows)]
        let job = job::Job::kill_on_close()?;
        #[cfg_attr(not(windows), allow(unused_mut))]
        let mut child = cmd.spawn().map_err(Error::Spawn)?;
        #[cfg(windows)]
        if let Err(e) = job.assign(&child) {
            let _ = child.kill();
            let _ = child.wait();
            return Err(e.into());
        }
        let mut gv = Gvproxy {
            child,
            #[cfg(windows)]
            _job: job,
            vm_link: vm_link.clone(),
            api: ApiClient::new(&api_sock),
            log: log.clone(),
        };
        let deadline = Instant::now() + cfg.start_timeout;
        for path in [&vm_link, &api_sock] {
            loop {
                if path.exists() {
                    break;
                }
                if let Some(status) = gv.child.try_wait()? {
                    return Err(Error::Exited {
                        code: status.code(),
                        last_line: last_line(&log),
                        log,
                    });
                }
                if Instant::now() >= deadline {
                    return Err(Error::StartTimeout {
                        path: path.clone(),
                        secs: cfg.start_timeout.as_secs(),
                        last_line: last_line(&log),
                        log,
                    });
                }
                std::thread::sleep(Duration::from_millis(20));
            }
        }
        Ok(gv)
    }

    /// AF_UNIX stream (QEMU framing) to attach the VM's virtio-net device to.
    pub fn vm_link(&self) -> &Path {
        &self.vm_link
    }

    /// gvproxy's log file.
    pub fn log(&self) -> &Path {
        &self.log
    }

    pub fn pid(&self) -> u32 {
        self.child.id()
    }

    pub fn api(&self) -> &ApiClient {
        &self.api
    }

    /// Publish `guest_port` on `127.0.0.1:host_port`; `host_port == 0` picks a
    /// free port. Returns the host address.
    pub fn expose(
        &self,
        host_port: u16,
        guest_port: u16,
        protocol: Protocol,
    ) -> Result<SocketAddr> {
        let host = SocketAddr::from(([127, 0, 0, 1], host_port));
        let host = if host_port == 0 {
            free_loopback_port(protocol)?
        } else {
            host
        };
        self.api.expose(host, guest_port, protocol)?;
        Ok(host)
    }

    pub fn unexpose(&self, host: SocketAddr, protocol: Protocol) -> Result<()> {
        self.api.unexpose(host, protocol)
    }

    pub fn forwards(&self) -> Result<Vec<Forward>> {
        self.api.forwards()
    }

    /// `Some(status)` once the process has exited.
    pub fn try_wait(&mut self) -> Result<Option<std::process::ExitStatus>> {
        Ok(self.child.try_wait()?)
    }

    /// Stop gvproxy and wait for it.
    pub fn stop(mut self) -> Result<()> {
        self.kill()
    }

    fn kill(&mut self) -> Result<()> {
        if self.child.try_wait()?.is_none() {
            match self.child.kill() {
                Err(e) if e.kind() != std::io::ErrorKind::InvalidInput => return Err(e.into()),
                _ => {}
            }
        }
        self.child.wait()?;
        let _ = std::fs::remove_file(&self.vm_link);
        let _ = std::fs::remove_file(self.api.socket());
        Ok(())
    }
}

impl Drop for Gvproxy {
    fn drop(&mut self) {
        let _ = self.kill();
    }
}

/// gvproxy command line: VM link (QEMU framing), API socket, no SSH forward,
/// and the flags that enforce `scope`.
pub(crate) fn args(vm_link: &Path, api: &Path, debug: bool, scope: Scope) -> Vec<String> {
    let mut a = vec![
        "-listen-qemu".to_string(),
        unix_url(vm_link),
        "-listen".to_string(),
        unix_url(api),
        // No default 2222 -> guest:22 forward on the host.
        "-ssh-port".to_string(),
        "-1".to_string(),
    ];
    if debug {
        a.push("-debug".to_string());
    }
    a.extend(scope.gvproxy_args());
    a
}

/// The last line with text in the log, empty when there is none. A log that
/// cannot be read is said here: it must not hide why the start failed.
fn last_line(log: &Path) -> String {
    let text = match std::fs::read(log) {
        Ok(text) => text,
        Err(e) => return format!("its log could not be read: {e}"),
    };
    let text = String::from_utf8_lossy(&text);
    let line = text.lines().rev().map(str::trim).find(|l| !l.is_empty());
    line.unwrap_or_default().to_string()
}

fn free_loopback_port(protocol: Protocol) -> Result<SocketAddr> {
    Ok(match protocol {
        Protocol::Tcp => TcpListener::bind(("127.0.0.1", 0))?.local_addr()?,
        Protocol::Udp => std::net::UdpSocket::bind(("127.0.0.1", 0))?.local_addr()?,
    })
}

#[cfg(windows)]
mod job {
    //! Job Object with kill-on-close: the child dies when the last handle to
    //! the job closes, i.e. when the owner exits for any reason.
    use std::io;
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};

    use windows_sys::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation,
        SetInformationJobObject, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
        JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    };

    #[derive(Debug)]
    pub struct Job(OwnedHandle);

    impl Job {
        pub fn kill_on_close() -> io::Result<Self> {
            // SAFETY: no name, default security; checked for null.
            let h = unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) };
            if h.is_null() {
                return Err(io::Error::last_os_error());
            }
            // SAFETY: `h` is a fresh, owned job handle.
            let job = Job(unsafe { OwnedHandle::from_raw_handle(h) });
            // SAFETY: zeroed is a valid value of this plain-data struct.
            let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = unsafe { std::mem::zeroed() };
            info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            // SAFETY: valid handle, pointer and size of the matching struct.
            let ok = unsafe {
                SetInformationJobObject(
                    job.0.as_raw_handle(),
                    JobObjectExtendedLimitInformation,
                    &info as *const _ as *const _,
                    std::mem::size_of_val(&info) as u32,
                )
            };
            if ok == 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(job)
        }

        pub fn assign(&self, child: &std::process::Child) -> io::Result<()> {
            // SAFETY: both handles are valid for the duration of the call.
            let ok =
                unsafe { AssignProcessToJobObject(self.0.as_raw_handle(), child.as_raw_handle()) };
            if ok == 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn args_disable_ssh_forward_and_use_unix_urls() {
        let a = args(
            Path::new("/d/vm.sock"),
            Path::new("/d/api.sock"),
            false,
            Scope::Any,
        );
        assert_eq!(
            a,
            [
                "-listen-qemu",
                "unix:///d/vm.sock",
                "-listen",
                "unix:///d/api.sock",
                "-ssh-port",
                "-1"
            ]
        );
        assert!(
            args(Path::new("a"), Path::new("b"), true, Scope::Any).contains(&"-debug".to_string())
        );
    }

    #[test]
    fn args_carry_the_scope_flags() {
        let a = args(Path::new("a"), Path::new("b"), false, Scope::None);
        assert!(a.ends_with(&Scope::None.gvproxy_args()));
    }

    #[test]
    fn missing_exe_is_a_typed_error() {
        let d = tempfile::tempdir().unwrap();
        let e =
            Gvproxy::start(&GvproxyConfig::new(d.path().join("nope.exe"), d.path())).unwrap_err();
        assert!(matches!(e, Error::NotFound(_)));
    }

    /// A stand-in for gvproxy: a shell or batch script of `lines`.
    fn script(dir: &Path, lines: &[&str]) -> PathBuf {
        #[cfg(windows)]
        {
            let exe = dir.join("gvproxy.cmd");
            std::fs::write(&exe, format!("@echo off\r\n{}\r\n", lines.join("\r\n"))).unwrap();
            exe
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let exe = dir.join("gvproxy.sh");
            std::fs::write(&exe, format!("#!/bin/sh\n{}\n", lines.join("\n"))).unwrap();
            std::fs::set_permissions(&exe, std::fs::Permissions::from_mode(0o755)).unwrap();
            exe
        }
    }

    /// The script line that ends it with exit code 3.
    const EXIT_3: &str = if cfg!(windows) { "exit /b 3" } else { "exit 3" };

    #[test]
    fn a_gvproxy_that_exits_says_why() {
        let d = tempfile::tempdir().unwrap();
        let exe = script(
            d.path(),
            &["echo starting", "echo qemu listen error: too long", EXIT_3],
        );
        let e = Gvproxy::start(&GvproxyConfig::new(exe, d.path().join("net"))).unwrap_err();
        let shown = e.to_string();
        let Error::Exited {
            code,
            last_line,
            log,
        } = e
        else {
            panic!("{e:?}");
        };
        assert_eq!(code, Some(3));
        assert_eq!(last_line, "qemu listen error: too long");
        assert_eq!(log, d.path().join("net").join("gvproxy.log"));
        assert!(
            shown.contains("exit code 3") && shown.contains("qemu listen error: too long"),
            "{shown}"
        );
    }

    #[test]
    fn a_gvproxy_that_exits_without_a_word_says_so() {
        let d = tempfile::tempdir().unwrap();
        let exe = script(d.path(), &[EXIT_3]);
        let e = Gvproxy::start(&GvproxyConfig::new(exe, d.path().join("net"))).unwrap_err();
        assert!(
            matches!(&e, Error::Exited { last_line, .. } if last_line.is_empty()),
            "{e:?}"
        );
        assert!(e.to_string().contains("it wrote nothing"), "{e}");
    }

    #[test]
    fn a_log_that_cannot_be_read_is_named_in_its_place() {
        let d = tempfile::tempdir().unwrap();
        let line = last_line(&d.path().join("none.log"));
        assert!(line.starts_with("its log could not be read: "), "{line}");
    }

    /// The script removes its own log (its working directory has it).
    #[cfg(unix)]
    #[test]
    fn an_exit_without_a_log_keeps_its_code() {
        let d = tempfile::tempdir().unwrap();
        let exe = script(d.path(), &["rm gvproxy.log", EXIT_3]);
        let e = Gvproxy::start(&GvproxyConfig::new(exe, d.path().join("net"))).unwrap_err();
        let shown = e.to_string();
        assert!(matches!(e, Error::Exited { code: Some(3), .. }), "{e:?}");
        assert!(shown.contains("its log could not be read"), "{shown}");
    }

    #[test]
    fn a_gvproxy_that_hangs_says_what_it_wrote_last() {
        let d = tempfile::tempdir().unwrap();
        let hang = if cfg!(windows) {
            "ping -n 60 127.0.0.1 >nul"
        } else {
            "exec sleep 60"
        };
        let exe = script(d.path(), &["echo waiting for the network", hang]);
        let mut cfg = GvproxyConfig::new(exe, d.path().join("net"));
        cfg.start_timeout = Duration::from_secs(3);
        let e = Gvproxy::start(&cfg).unwrap_err();
        let shown = e.to_string();
        assert!(
            matches!(&e, Error::StartTimeout { last_line, .. } if last_line == "waiting for the network"),
            "{e:?}"
        );
        assert!(
            shown.contains("within 3 s") && shown.contains("waiting for the network"),
            "{shown}"
        );
    }

    #[test]
    fn free_port_is_loopback() {
        let a = free_loopback_port(Protocol::Tcp).unwrap();
        assert!(a.ip().is_loopback() && a.port() != 0);
    }
}
