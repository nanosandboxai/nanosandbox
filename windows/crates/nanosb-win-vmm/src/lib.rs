//! Boot and own one WHP microVM through libkrun 2.0: boot subprocess,
//! console pipes, vsock bridge, pause, stop.
//!
//! Part of the Windows backend for nanosandbox (see `docs/roadmap.md`).
//! nanosandbox depends on this crate only under `cfg(windows)`.
//!
//! One VM per process (design §5): [`VmCommand::spawn`] writes the
//! [`VmSpec`] to the run directory and starts `nanosb-vm.exe --spec <file>`
//! in a kill-on-close Job Object. `nanosb-vm.exe` (this crate's binary,
//! [`boot_subprocess_main`]) loads the patched `krun.dll` from the deps
//! directory, builds the VM and runs it; its exit code is the guest
//! workload's exit code and its stdio is the guest console. `spawn` returns
//! once the VM is ready to run, so a failure preparing it (a share, a disk,
//! libkrun) is `spawn`'s error, not a later exit.
//!
//! ```no_run
//! # #[cfg(windows)] fn main() -> Result<(), nanosb_win_vmm::VmError> {
//! use nanosb_win_vmm::{VmHandle, VmSpec};
//! let mut spec = VmSpec::new(r"C:\images\alpine.ext4", vec!["/bin/sh".into(), "-c".into(), "echo ok".into()], r"C:\run\vm1");
//! spec.deps_dir = Some(r"C:\nanosb\bin".into());
//! let mut vm = VmHandle::spawn(&spec)?;
//! let code = vm.wait()?;
//! # Ok(()) }
//! # #[cfg(not(windows))] fn main() {}
//! ```
//!
//! Everything but the spec types is Windows-only.

pub mod error;
pub mod limits;
pub mod spec;

pub use error::{VmError, EXIT_BOOT_FAILED, EXIT_GRACEFUL, EXIT_KILLED};
pub use limits::{Limits, BACKEND_MAX_CPUS, MIN_MEMORY_MIB};
pub use spec::{ConsoleMode, Disk, DiskFormat, LogLevel, NetLink, Share, VmSpec, VsockBridge};

#[cfg(windows)]
mod boot;
#[cfg(windows)]
mod bridge;
#[cfg(windows)]
mod control;
#[cfg(windows)]
mod handle;
#[cfg(windows)]
mod log;
#[cfg(windows)]
mod pipe;
#[cfg(windows)]
mod share;

#[cfg(windows)]
pub use boot::{boot_subprocess_main, BOOT_ERROR_FILE, LOG_FILE, SPEC_FILE};
#[cfg(windows)]
pub use handle::{VmCommand, VmHandle, BOOT_EXE, DEFAULT_READY_TIMEOUT};
#[cfg(windows)]
pub use pipe::endpoint_name;
