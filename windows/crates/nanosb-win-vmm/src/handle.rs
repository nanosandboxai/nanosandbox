//! The owner side: [`VmHandle`] starts `nanosb-vm.exe` for a spec and
//! controls it (WIN-32, WIN-33, WIN-35).

use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStderr, ChildStdin, ChildStdout, Command, Stdio};
use std::time::{Duration, Instant};

use windows_sys::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation,
    SetInformationJobObject, TerminateJobObject, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
    JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
};
use windows_sys::Win32::System::Threading::CREATE_NO_WINDOW;

use crate::boot::{BOOT_ERROR_FILE, LOG_FILE, NOTICES_FILE, SPEC_FILE};
use crate::error::{VmError, EXIT_KILLED};
use crate::limits::Limits;
use crate::spec::VmSpec;
use crate::{boot, control};

/// Name of the boot executable, looked up next to the current executable
/// unless [`VmCommand::boot_exe`] says otherwise.
pub const BOOT_EXE: &str = "nanosb-vm.exe";

/// Default bound on how long [`VmCommand::spawn`] waits for the boot
/// process to finish preparing the VM (shares, disks, devices).
pub const DEFAULT_READY_TIMEOUT: Duration = Duration::from_secs(300);

#[link(name = "ntdll")]
extern "system" {
    fn NtSuspendProcess(process: *mut core::ffi::c_void) -> i32;
    fn NtResumeProcess(process: *mut core::ffi::c_void) -> i32;
}

/// How to start a VM: the spec plus host-side choices.
pub struct VmCommand {
    spec: VmSpec,
    boot_exe: Option<PathBuf>,
    stdin: Option<Stdio>,
    stdout: Option<Stdio>,
    stderr: Option<Stdio>,
    ready_timeout: Duration,
}

impl VmCommand {
    pub fn new(spec: VmSpec) -> Self {
        Self {
            spec,
            boot_exe: None,
            stdin: None,
            stdout: None,
            stderr: None,
            ready_timeout: DEFAULT_READY_TIMEOUT,
        }
    }

    /// How long [`spawn`](Self::spawn) waits for the boot process to get
    /// the VM ready to run (default [`DEFAULT_READY_TIMEOUT`]). Past it the
    /// boot process is killed and `spawn` fails.
    pub fn ready_timeout(mut self, t: Duration) -> Self {
        self.ready_timeout = t;
        self
    }

    /// Path of `nanosb-vm.exe` (default: next to the current executable,
    /// then in the spec's deps dir).
    pub fn boot_exe(mut self, exe: impl Into<PathBuf>) -> Self {
        self.boot_exe = Some(exe.into());
        self
    }

    /// Console stdin (default: a pipe, see [`VmHandle::take_stdin`]).
    pub fn stdin(mut self, s: Stdio) -> Self {
        self.stdin = Some(s);
        self
    }

    /// Console stdout (default: a pipe, see [`VmHandle::take_stdout`]).
    pub fn stdout(mut self, s: Stdio) -> Self {
        self.stdout = Some(s);
        self
    }

    /// Console stderr (default: a pipe; unused in tty mode).
    pub fn stderr(mut self, s: Stdio) -> Self {
        self.stderr = Some(s);
        self
    }

    fn find_boot_exe(&self) -> Result<PathBuf, VmError> {
        if let Some(p) = &self.boot_exe {
            return if p.is_file() {
                Ok(p.clone())
            } else {
                Err(VmError::NotFound {
                    what: "nanosb-vm.exe",
                    path: p.clone(),
                })
            };
        }
        let mut tried = Vec::new();
        if let Some(dir) = std::env::current_exe()?.parent() {
            tried.push(dir.join(BOOT_EXE));
        }
        if let Some(d) = &self.spec.deps_dir {
            tried.push(d.join(BOOT_EXE));
        }
        tried
            .iter()
            .find(|p| p.is_file())
            .cloned()
            .ok_or_else(|| VmError::NotFound {
                what: "nanosb-vm.exe",
                path: tried
                    .first()
                    .cloned()
                    .unwrap_or_else(|| PathBuf::from(BOOT_EXE)),
            })
    }

    /// Validates the spec, starts the boot subprocess in a kill-on-close
    /// Job Object (when the last handle of the [`VmHandle`] goes, or the
    /// owner process dies, the VM dies with it) and waits until the VM is
    /// ready to run.
    ///
    /// Ready means the boot process has prepared everything (shares, disks,
    /// devices, control channel) and is about to run the guest. A failure
    /// on the way is returned here as [`VmError::Boot`] with the reason,
    /// never as a handle of a VM that exits later. A guest that already
    /// ran and exited gives a handle whose [`VmHandle::wait`] returns its
    /// exit code.
    pub fn spawn(self) -> Result<VmHandle, VmError> {
        let exe = self.find_boot_exe()?;
        let spec = &self.spec;
        spec.validate(&Limits::host()?, &boot::deps_dir(spec, &exe))?;
        std::fs::create_dir_all(&spec.run_dir)?;
        for old in [BOOT_ERROR_FILE, NOTICES_FILE] {
            let _ = std::fs::remove_file(spec.run_dir.join(old));
        }
        let spec_path = spec.run_dir.join(SPEC_FILE);
        std::fs::write(
            &spec_path,
            serde_json::to_vec_pretty(spec).map_err(|e| VmError::InvalidSpec(e.to_string()))?,
        )?;
        let job = Job::kill_on_close()?;
        use std::os::windows::process::CommandExt;
        let child = Command::new(&exe)
            .arg("--spec")
            .arg(&spec_path)
            .stdin(self.stdin.unwrap_or_else(Stdio::piped))
            .stdout(self.stdout.unwrap_or_else(Stdio::piped))
            .stderr(self.stderr.unwrap_or_else(Stdio::piped))
            .creation_flags(CREATE_NO_WINDOW)
            .spawn()?;
        let mut handle = VmHandle {
            child,
            job,
            run_dir: spec.run_dir.clone(),
            paused: false,
            status: None,
        };
        // nanosb-vm.exe starts no processes of its own before it has read
        // the spec, so assigning right after creation leaves no gap.
        if let Err(e) = handle.job.assign(&handle.child) {
            let _ = handle.child.kill();
            let _ = handle.child.wait();
            return Err(e.into());
        }
        handle.wait_ready(self.ready_timeout)?;
        Ok(handle)
    }
}

/// A running VM: the boot subprocess and its Job Object.
pub struct VmHandle {
    child: Child,
    job: Job,
    run_dir: PathBuf,
    paused: bool,
    status: Option<i32>,
}

impl VmHandle {
    /// Shortcut for `VmCommand::new(spec.clone()).spawn()`.
    pub fn spawn(spec: &VmSpec) -> Result<Self, VmError> {
        VmCommand::new(spec.clone()).spawn()
    }

    /// Process id of the boot subprocess.
    pub fn pid(&self) -> u32 {
        self.child.id()
    }

    pub fn run_dir(&self) -> &Path {
        &self.run_dir
    }

    /// libkrun and boot-process log.
    pub fn log_path(&self) -> PathBuf {
        self.run_dir.join(LOG_FILE)
    }

    /// What preparing the VM wants the user to know, e.g. files of a shared
    /// folder that could not be put back in their place.
    pub fn notices(&self) -> Vec<String> {
        std::fs::read(self.run_dir.join(NOTICES_FILE))
            .ok()
            .and_then(|text| serde_json::from_slice(&text).ok())
            .unwrap_or_default()
    }

    /// The console stdin pipe; dropping it gives the guest workload EOF.
    pub fn take_stdin(&mut self) -> Option<ChildStdin> {
        self.child.stdin.take()
    }

    pub fn take_stdout(&mut self) -> Option<ChildStdout> {
        self.child.stdout.take()
    }

    pub fn take_stderr(&mut self) -> Option<ChildStderr> {
        self.child.stderr.take()
    }

    /// Waits until the boot process answers on its control channel (it
    /// serves it right before running the guest) or exits. An exit with a
    /// boot error is that error; past `timeout` the VM is killed.
    fn wait_ready(&mut self, timeout: Duration) -> Result<(), VmError> {
        let deadline = Instant::now() + timeout;
        loop {
            if self.try_wait()?.is_some() {
                return Ok(());
            }
            if control::request(&self.run_dir, self.pid(), "ping").is_ok_and(|a| a == "pong") {
                return Ok(());
            }
            if Instant::now() >= deadline {
                let _ = self.kill();
                return Err(VmError::Boot(format!(
                    "the VM was not ready within {} s (log: {})",
                    timeout.as_secs(),
                    self.log_path().display()
                )));
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    fn running(&mut self) -> Result<(), VmError> {
        if self.try_wait()?.is_some() {
            return Err(VmError::Exited);
        }
        Ok(())
    }

    /// Freezes the whole VM (every thread of the boot process) without
    /// killing it. The guest clock source (Hyper-V TSC page) keeps counting
    /// and krun-init's timesync corrects the wall clock after resume.
    pub fn pause(&mut self) -> Result<(), VmError> {
        self.running()?;
        if !self.paused {
            nt(
                unsafe { NtSuspendProcess(self.child.as_raw_handle() as _) },
                "NtSuspendProcess",
            )?;
            self.paused = true;
        }
        Ok(())
    }

    pub fn resume(&mut self) -> Result<(), VmError> {
        self.running()?;
        if self.paused {
            nt(
                unsafe { NtResumeProcess(self.child.as_raw_handle() as _) },
                "NtResumeProcess",
            )?;
            self.paused = false;
        }
        Ok(())
    }

    pub fn is_paused(&self) -> bool {
        self.paused
    }

    /// Stops the VM. Graceful: the boot process flushes the writable disks
    /// and exits with 143; if it does not within `grace`, it is killed.
    /// Not graceful: the job is terminated, exit code 137. Returns the exit
    /// code.
    pub fn stop(&mut self, graceful: bool, grace: Duration) -> Result<i32, VmError> {
        if let Some(code) = self.try_wait()? {
            return Ok(code);
        }
        if graceful {
            if self.paused {
                self.resume()?;
            }
            if control::request(&self.run_dir, self.pid(), "stop")
                .ok()
                .as_deref()
                == Some("ok")
            {
                let deadline = Instant::now() + grace;
                while Instant::now() < deadline {
                    if let Some(code) = self.try_wait()? {
                        return Ok(code);
                    }
                    std::thread::sleep(Duration::from_millis(20));
                }
            }
        }
        self.kill()
    }

    /// Kills the VM and everything in its job; exit code 137.
    pub fn kill(&mut self) -> Result<i32, VmError> {
        if let Some(code) = self.try_wait()? {
            return Ok(code);
        }
        self.job.terminate(EXIT_KILLED as u32)?;
        self.wait()
    }

    /// The exit code if the VM has exited.
    pub fn try_wait(&mut self) -> Result<Option<i32>, VmError> {
        if self.status.is_none() {
            if let Some(st) = self.child.try_wait()? {
                self.status = Some(self.exit_code(st)?);
            }
        }
        Ok(self.status)
    }

    /// Waits for the VM to exit and returns its exit code: the guest
    /// workload's code, 143 after a graceful stop, 137 after a kill. A boot
    /// failure (nothing ran in the guest) is [`VmError::Boot`].
    pub fn wait(&mut self) -> Result<i32, VmError> {
        if let Some(code) = self.status {
            return Ok(code);
        }
        let st = self.child.wait()?;
        let code = self.exit_code(st)?;
        self.status = Some(code);
        Ok(code)
    }

    fn exit_code(&self, st: std::process::ExitStatus) -> Result<i32, VmError> {
        if let Ok(msg) = std::fs::read_to_string(self.run_dir.join(BOOT_ERROR_FILE)) {
            return Err(VmError::Boot(msg));
        }
        Ok(st.code().unwrap_or(EXIT_KILLED))
    }

    /// Asks the boot process to answer on its control channel (for tests
    /// and health checks).
    pub fn ping(&mut self) -> Result<(), VmError> {
        self.running()?;
        match control::request(&self.run_dir, self.pid(), "ping")?.as_str() {
            "pong" => Ok(()),
            other => Err(VmError::Boot(format!("control channel answered {other:?}"))),
        }
    }
}

impl Drop for VmHandle {
    fn drop(&mut self) {
        // The job's kill-on-close does the rest; also reap the child.
        if self.status.is_none() {
            let _ = self.job.terminate(EXIT_KILLED as u32);
            let _ = self.child.wait();
        }
    }
}

fn nt(status: i32, what: &str) -> Result<(), VmError> {
    if status < 0 {
        Err(VmError::Io(std::io::Error::other(format!(
            "{what}: NTSTATUS {status:#x}"
        ))))
    } else {
        Ok(())
    }
}

/// Job Object with kill-on-close.
struct Job(OwnedHandle);

impl Job {
    fn kill_on_close() -> std::io::Result<Self> {
        let h = unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) };
        if h.is_null() {
            return Err(std::io::Error::last_os_error());
        }
        let job = Job(unsafe { OwnedHandle::from_raw_handle(h as _) });
        let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = unsafe { std::mem::zeroed() };
        info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        let ok = unsafe {
            SetInformationJobObject(
                job.0.as_raw_handle() as _,
                JobObjectExtendedLimitInformation,
                (&raw const info).cast(),
                std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            )
        };
        if ok == 0 {
            return Err(std::io::Error::last_os_error());
        }
        Ok(job)
    }

    fn assign(&self, child: &Child) -> std::io::Result<()> {
        if unsafe {
            AssignProcessToJobObject(self.0.as_raw_handle() as _, child.as_raw_handle() as _)
        } == 0
        {
            return Err(std::io::Error::last_os_error());
        }
        Ok(())
    }

    fn terminate(&self, code: u32) -> std::io::Result<()> {
        if unsafe { TerminateJobObject(self.0.as_raw_handle() as _, code) } == 0 {
            return Err(std::io::Error::last_os_error());
        }
        Ok(())
    }
}
