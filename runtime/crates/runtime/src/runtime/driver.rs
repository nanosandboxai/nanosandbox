//! The VM driver seam: one trait per hypervisor backend.

use crate::config::{ConsoleSpec, ExtraMount, SandboxConfig};
use crate::error::Result;
use std::path::{Path, PathBuf};

/// A hypervisor backend that can create, run and tear down sandbox VMs.
/// What the host tells a guest that holds its VM up after the workload.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HoldSignal {
    /// The save goes on: hold on.
    Saving,
    /// It is over: end the VM.
    Release,
}

/// What the last save of a sandbox's work that only its guest holds came to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WorkState {
    /// All of it is in the project, the sandbox's branch at commit `head`, in
    /// the project's ref `to`. But for what git ignores, which no save takes:
    /// `ignored` names the topmost of it (empty: nothing is ignored).
    Saved {
        head: String,
        to: String,
        ignored: String,
        /// The refs its other work is in, and their commits.
        more: Vec<(String, String)>,
    },
    /// Not all of it: why, and what stayed in the sandbox.
    Unsaved(String),
    /// Not all of it, for what saving again does not change (a commit that
    /// fails, a repository inside the project, names git refuses): what to fix
    /// in the sandbox.
    Stuck(String),
}

impl WorkState {
    /// Whether this save is the last one of its run. A complete one always is: nothing
    /// runs in the guest since and its disks are held, so another one could only fail,
    /// and hide it. Any other, unless it was `cut` for a stop, whose own save follows.
    pub fn stands(&self, cut: bool) -> bool {
        matches!(self, Self::Saved { .. }) || !cut
    }
}

/// Where the last start leaves what its boot says ([`VmDriver::boot_output`]). The
/// guest agent's lines come first on the console's stderr, before the workload's.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BootOutput {
    /// The line the guest agent writes there when the boot is over
    /// ([`crate::config::BOOT_END_ENV`]).
    pub end_mark: String,
    /// Not empty from just before the workload's program is executed.
    pub ran_sign: PathBuf,
    /// The VM process's log, with the guest kernel's console in it (Windows). `None`:
    /// its lines are in this process's log, as `[vm-<id>] <line>`.
    pub kernel_log: Option<PathBuf>,
    /// Where this start's lines begin in it.
    pub kernel_log_from: u64,
}

#[async_trait::async_trait]
pub trait VmDriver: Send + Sync {
    fn name(&self) -> &'static str;
    async fn create(
        &self,
        id: &str,
        config: &SandboxConfig,
        bundle_path: Option<&Path>,
    ) -> Result<()>;
    async fn start(&self, id: &str) -> Result<()>;
    /// Start the VM in next mode with console fds and extra mounts.
    async fn start_next(
        &self,
        id: &str,
        console: Option<ConsoleSpec>,
        extra_mounts: Vec<ExtraMount>,
    ) -> Result<()>;
    /// Forward a guest port to an explicit remote host inside the guest stack.
    fn expose_port_to(
        &self,
        id: &str,
        port: u16,
        remote_host: &str,
    ) -> std::result::Result<(), String>;
    fn guest_ip(&self, id: &str) -> Option<String>;
    fn is_vm_running(&self, id: &str) -> bool;
    fn vm_pid(&self, id: &str) -> Option<i32>;
    fn vm_exit_code(&self, id: &str) -> Option<i32>;
    /// Whether the workload of a VM that has ended ran at all: if not, the
    /// sandbox failed to start.
    fn workload_ran(&self, id: &str) -> bool;
    /// What the last boot's host side wants the user to know: a mount left
    /// out, a copy shared instead of a file.
    fn boot_notices(&self, id: &str) -> Vec<String>;
    /// Why the guest agent gave up the last boot, when it said so.
    fn boot_failure(&self, id: &str) -> Option<String>;
    /// Where the lines of the last boot are. `None`: the root is a folder, which no
    /// agent sets up, or the guest's agent is an older one that does not say where
    /// they end; what the VM process said is in this process's log.
    fn boot_output(&self, _id: &str) -> Option<BootOutput> {
        None
    }
    /// [`VmDriver::stop`] asks the guest nothing from now on: its VM was
    /// killed.
    fn killed(&self, _id: &str) {}
    /// Whether the guest of `id` keeps writes in memory that go to a disk:
    /// what is in a share is with the host at once.
    fn writes_to_disks(&self, _id: &str) -> bool {
        true
    }
    /// Before a stop or kill: bring the sandbox's work that only its guest has
    /// to the project (Windows' isolated workspace). Elsewhere the host has it.
    /// A `kill` gives it little time; `cancel` ends it at once.
    fn save_work(&self, _id: &str, _kill: bool, _cancel: &dyn Fn() -> bool) {}
    /// What the last save of the sandbox's work came to; `None` where only
    /// the guest never holds work (no isolated workspace).
    fn work_state(&self, _id: &str) -> Option<WorkState> {
        None
    }
    /// While a save of the sandbox's work runs: what the host has received of
    /// it so far, in bytes. `None` otherwise, and where nothing is saved.
    fn save_moved(&self, _id: &str) -> Option<u64> {
        None
    }
    /// The workload's exit code, and when the guest said so, once it ended
    /// while the guest holds the VM up for the save
    /// ([`runtime_config::WORKLOAD_HOLD_ENV`]).
    fn workload_ended(&self, _id: &str) -> Option<(i32, std::time::SystemTime)> {
        None
    }
    /// Tell the guest that holds the VM after its workload what the host does.
    fn signal_workload(&self, _id: &str, _signal: HoldSignal) {}
    async fn stop(&self, id: &str) -> Result<()>;
    async fn destroy(&self, id: &str) -> Result<()>;
}

#[cfg(unix)]
#[async_trait::async_trait]
impl VmDriver for super::LibkrunRuntime {
    fn name(&self) -> &'static str {
        "libkrun"
    }
    async fn create(
        &self,
        id: &str,
        config: &SandboxConfig,
        bundle_path: Option<&Path>,
    ) -> Result<()> {
        super::LibkrunRuntime::create(self, id, config, bundle_path).await
    }
    async fn start(&self, id: &str) -> Result<()> {
        super::LibkrunRuntime::start(self, id).await
    }
    async fn start_next(
        &self,
        id: &str,
        console: Option<ConsoleSpec>,
        extra_mounts: Vec<ExtraMount>,
    ) -> Result<()> {
        super::LibkrunRuntime::start_next(self, id, console, extra_mounts).await
    }
    fn expose_port_to(
        &self,
        id: &str,
        port: u16,
        remote_host: &str,
    ) -> std::result::Result<(), String> {
        super::LibkrunRuntime::expose_port_to(self, id, port, remote_host)
    }
    fn guest_ip(&self, id: &str) -> Option<String> {
        super::LibkrunRuntime::guest_ip(self, id)
    }
    fn is_vm_running(&self, id: &str) -> bool {
        super::LibkrunRuntime::is_vm_running(self, id)
    }
    fn vm_pid(&self, id: &str) -> Option<i32> {
        super::LibkrunRuntime::vm_pid(self, id)
    }
    fn vm_exit_code(&self, id: &str) -> Option<i32> {
        super::LibkrunRuntime::vm_exit_code(self, id)
    }

    fn workload_ran(&self, id: &str) -> bool {
        super::LibkrunRuntime::workload_ran(self, id)
    }

    fn boot_notices(&self, id: &str) -> Vec<String> {
        super::LibkrunRuntime::boot_notices(self, id)
    }
    fn boot_failure(&self, id: &str) -> Option<String> {
        super::LibkrunRuntime::boot_failure(self, id)
    }
    fn boot_output(&self, id: &str) -> Option<BootOutput> {
        super::LibkrunRuntime::boot_output(self, id)
    }
    fn killed(&self, id: &str) {
        super::LibkrunRuntime::killed(self, id)
    }
    fn writes_to_disks(&self, id: &str) -> bool {
        super::LibkrunRuntime::writes_to_disks(self, id)
    }
    async fn stop(&self, id: &str) -> Result<()> {
        super::LibkrunRuntime::stop(self, id).await
    }
    async fn destroy(&self, id: &str) -> Result<()> {
        super::LibkrunRuntime::destroy(self, id).await
    }
}

/// The driver for this platform. Unix: libkrun.
#[cfg(unix)]
pub async fn detect_driver() -> Result<Box<dyn VmDriver>> {
    tracing::info!("Initializing libkrun FFI runtime - direct VM management");
    let runtime = super::LibkrunRuntime::new().await?;
    tracing::info!("Using libkrun FFI runtime");
    Ok(Box::new(runtime))
}

/// Windows: native WHP microVMs through libkrun (`nanosb-win-vmm`).
#[cfg(windows)]
pub async fn detect_driver() -> Result<Box<dyn VmDriver>> {
    let runtime = super::WhpRuntime::new()?;
    tracing::info!("Using WHP runtime (libkrun on Windows Hypervisor Platform)");
    Ok(Box::new(runtime))
}

#[cfg(test)]
mod tests {
    /// A stop that comes while a complete save is finished off changes nothing of it.
    #[test]
    fn a_complete_save_stands_whatever_comes_after() {
        use super::WorkState;
        let saved = WorkState::Saved {
            head: "a".into(),
            to: "r".into(),
            ignored: String::new(),
            more: Vec::new(),
        };
        assert!(saved.stands(true) && saved.stands(false));
        let cut = WorkState::Unsaved("stopped".into());
        assert!(cut.stands(false) && !cut.stands(true));
    }

    use super::*;

    #[cfg(unix)]
    #[tokio::test]
    async fn unix_driver_is_libkrun() {
        if let Ok(d) = detect_driver().await {
            assert_eq!(d.name(), "libkrun");
        }
    }

    /// `NANOSB_DEPS_DIR` set to `dir` while the guard lives (the crate's
    /// env lock held, the previous value restored on drop).
    #[cfg(windows)]
    struct DepsDir {
        prev: Option<std::ffi::OsString>,
        _lock: std::sync::MutexGuard<'static, ()>,
    }

    #[cfg(windows)]
    impl DepsDir {
        fn set(dir: &std::path::Path) -> Self {
            let lock = crate::TEST_ENV_LOCK
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            let prev = std::env::var_os("NANOSB_DEPS_DIR");
            std::env::set_var("NANOSB_DEPS_DIR", dir);
            Self { prev, _lock: lock }
        }
    }

    #[cfg(windows)]
    impl Drop for DepsDir {
        fn drop(&mut self) {
            match self.prev.take() {
                Some(v) => std::env::set_var("NANOSB_DEPS_DIR", v),
                None => std::env::remove_var("NANOSB_DEPS_DIR"),
            }
        }
    }

    /// `detect_driver()` run to completion (no lock held across an await).
    #[cfg(windows)]
    fn detect() -> Result<Box<dyn VmDriver>> {
        tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap()
            .block_on(detect_driver())
    }

    /// The support files the WHP driver needs in its deps dir.
    #[cfg(windows)]
    const SUPPORT_FILES: [&str; 3] = [
        nanosb_win_vmm::spec::KRUN_DLL,
        nanosb_win_vmm::spec::KRUNFW_DLL,
        nanosb_win_vmm::spec::KRUN_INIT,
    ];

    /// Every support file in the deps dir: `detect_driver` is the WHP
    /// driver (WHP itself is first used when a VM boots).
    #[cfg(windows)]
    #[test]
    fn windows_driver_is_whp() {
        let deps = tempfile::tempdir().unwrap();
        for f in SUPPORT_FILES {
            std::fs::write(deps.path().join(f), b"").unwrap();
        }
        let _env = DepsDir::set(deps.path());
        let d = detect().expect("the WHP driver");
        assert_eq!(d.name(), "whp");
    }

    /// No support files (GitHub's hosted runner, a fresh machine): exactly
    /// the typed error naming the folder and every missing file, never
    /// another driver.
    #[cfg(windows)]
    #[test]
    fn windows_driver_without_support_files_is_unsupported() {
        let deps = tempfile::tempdir().unwrap();
        let _env = DepsDir::set(deps.path());
        let err = detect().err().expect("no support files: an error");
        let want = format!(
            "WHP support files missing from {} (set NANOSB_DEPS_DIR): {}",
            deps.path().display(),
            SUPPORT_FILES.join(", ")
        );
        assert!(
            matches!(&err, crate::error::Error::UnsupportedPlatform { platform } if *platform == want),
            "{err:?}"
        );

        // One file missing: named alone.
        for f in [
            nanosb_win_vmm::spec::KRUN_DLL,
            nanosb_win_vmm::spec::KRUN_INIT,
        ] {
            std::fs::write(deps.path().join(f), b"").unwrap();
        }
        let err = detect().err().expect("libkrunfw.dll missing: an error");
        let want = format!(
            "WHP support files missing from {} (set NANOSB_DEPS_DIR): {}",
            deps.path().display(),
            nanosb_win_vmm::spec::KRUNFW_DLL
        );
        assert!(
            matches!(&err, crate::error::Error::UnsupportedPlatform { platform } if *platform == want),
            "{err:?}"
        );
    }
}
