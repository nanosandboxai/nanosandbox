//! Resource limits of the backend (WIN-37).

use crate::error::VmError;

/// The guest kernel (libkrunfw, `-windows` config) is built with
/// `CONFIG_NR_CPUS=16`: more vCPUs would be created but never brought up.
pub const BACKEND_MAX_CPUS: u8 = 16;

/// Smallest guest memory the kernel and init are known to boot with.
pub const MIN_MEMORY_MIB: u32 = 128;

/// What one VM may ask for on this host.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Limits {
    /// vCPU cap of the backend.
    pub max_cpus: u8,
    /// Guest memory cap: the host's physical memory.
    pub max_memory_mib: u32,
}

impl Limits {
    /// Limits of the current host.
    pub fn host() -> Result<Self, VmError> {
        Ok(Self {
            max_cpus: BACKEND_MAX_CPUS,
            max_memory_mib: host_memory_mib()?,
        })
    }

    /// Typed error if `cpus` or `memory_mib` is outside the limits.
    pub fn check(&self, cpus: u8, memory_mib: u32) -> Result<(), VmError> {
        if cpus == 0 || cpus > self.max_cpus {
            return Err(VmError::TooManyCpus {
                requested: cpus.into(),
                max: self.max_cpus.into(),
            });
        }
        if memory_mib < MIN_MEMORY_MIB {
            return Err(VmError::TooLittleMemory {
                requested: memory_mib,
                min: MIN_MEMORY_MIB,
            });
        }
        if memory_mib > self.max_memory_mib {
            return Err(VmError::TooMuchMemory {
                requested: memory_mib,
                max: self.max_memory_mib,
            });
        }
        Ok(())
    }
}

#[cfg(windows)]
fn host_memory_mib() -> Result<u32, VmError> {
    use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
    let mut m: MEMORYSTATUSEX = unsafe { std::mem::zeroed() };
    m.dwLength = std::mem::size_of::<MEMORYSTATUSEX>() as u32;
    if unsafe { GlobalMemoryStatusEx(&mut m) } == 0 {
        return Err(std::io::Error::last_os_error().into());
    }
    Ok(u32::try_from(m.ullTotalPhys / (1024 * 1024)).unwrap_or(u32::MAX))
}

#[cfg(not(windows))]
fn host_memory_mib() -> Result<u32, VmError> {
    Err(VmError::Unsupported)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn check_bounds() {
        let l = Limits {
            max_cpus: 16,
            max_memory_mib: 4096,
        };
        assert!(l.check(1, MIN_MEMORY_MIB).is_ok());
        assert!(l.check(16, 4096).is_ok());
        assert!(matches!(
            l.check(0, 512),
            Err(VmError::TooManyCpus {
                requested: 0,
                max: 16
            })
        ));
        assert!(matches!(
            l.check(17, 512),
            Err(VmError::TooManyCpus {
                requested: 17,
                max: 16
            })
        ));
        assert!(matches!(
            l.check(2, 4097),
            Err(VmError::TooMuchMemory {
                requested: 4097,
                max: 4096
            })
        ));
        assert!(matches!(
            l.check(2, 64),
            Err(VmError::TooLittleMemory {
                requested: 64,
                min: 128
            })
        ));
        let msg = l.check(17, 512).unwrap_err().to_string();
        assert!(msg.contains("17 vCPUs") && msg.contains("1 to 16"), "{msg}");
    }

    #[cfg(windows)]
    #[test]
    fn host_limits_are_sane() {
        let l = Limits::host().unwrap();
        assert_eq!(l.max_cpus, BACKEND_MAX_CPUS);
        assert!(l.max_memory_mib >= 1024, "{l:?}");
    }
}
