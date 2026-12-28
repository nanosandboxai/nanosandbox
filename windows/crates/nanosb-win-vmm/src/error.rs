//! Typed errors of the crate.

use std::path::PathBuf;

/// Everything that can go wrong creating, running or controlling a VM.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum VmError {
    /// More vCPUs than the backend supports (or zero).
    #[error("{requested} vCPUs requested; this backend supports 1 to {max}")]
    TooManyCpus { requested: u32, max: u32 },
    /// More guest memory than the host has.
    #[error("{requested} MiB of guest memory requested; the host allows at most {max} MiB")]
    TooMuchMemory { requested: u32, max: u32 },
    /// Less guest memory than the kernel needs.
    #[error("{requested} MiB of guest memory requested; at least {min} MiB are needed")]
    TooLittleMemory { requested: u32, min: u32 },
    /// A file or directory the spec names does not exist.
    #[error("{what} not found: {}", path.display())]
    NotFound { what: &'static str, path: PathBuf },
    /// krun.dll, libkrunfw.dll or krun-init is missing from the deps dir.
    #[error("{name} not found in the deps dir: {}", path.display())]
    MissingDependency { name: &'static str, path: PathBuf },
    /// An AF_UNIX path longer than Windows allows.
    #[error("path too long for an AF_UNIX socket ({} > {max} bytes): {}", path.as_os_str().len(), path.display())]
    PathTooLong { path: PathBuf, max: usize },
    /// The spec is inconsistent.
    #[error("invalid VM spec: {0}")]
    InvalidSpec(String),
    /// krun.dll could not be loaded or lacks a symbol.
    #[error("cannot load libkrun: {0}")]
    Library(String),
    /// libkrun refused the configuration or failed to start the VM.
    #[error("libkrun: {0}")]
    Vmm(String),
    /// The boot subprocess failed before the guest ran (message from its
    /// `boot-error.txt`).
    #[error("VM boot failed: {0}")]
    Boot(String),
    /// The operation needs a running VM.
    #[error("the VM has exited")]
    Exited,
    /// This platform cannot run WHP VMs.
    #[error("nanosb-win-vmm runs VMs on Windows only")]
    Unsupported,
    #[error(transparent)]
    Io(#[from] std::io::Error),
}

/// Exit code of a VM stopped gracefully (`128 + SIGTERM`), the nanosandbox
/// contract.
pub const EXIT_GRACEFUL: i32 = 143;
/// Exit code of a killed VM (`128 + SIGKILL`).
pub const EXIT_KILLED: i32 = 137;
/// Exit code of the boot subprocess when it failed before the guest ran;
/// the reason is in `<run_dir>\boot-error.txt`.
pub const EXIT_BOOT_FAILED: i32 = 125;
