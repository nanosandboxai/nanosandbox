//! Windows implementation of the machine checks.

use std::ffi::c_void;
use std::os::windows::ffi::OsStrExt;
use std::path::Path;

use windows_sys::Win32::Foundation::{FreeLibrary, HMODULE};
use windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
use windows_sys::Win32::System::LibraryLoader::{
    GetModuleHandleW, GetProcAddress, LoadLibraryExW, LOAD_LIBRARY_SEARCH_SYSTEM32,
};
use windows_sys::Win32::System::SystemInformation::OSVERSIONINFOW;
use windows_sys::Win32::System::Threading::{
    GetCurrentProcess, IsProcessorFeaturePresent, IsWow64Process2,
};

use crate::{check_arch, check_build, Check, Status, ENABLE_WHP_FIX};

/// `PF_VIRT_FIRMWARE_ENABLED`: VT-x/AMD-V enabled in firmware.
const PF_VIRT_FIRMWARE_ENABLED: u32 = 21;
const IMAGE_FILE_MACHINE_AMD64: u16 = 0x8664;
const IMAGE_FILE_MACHINE_ARM64: u16 = 0xAA64;
/// `WHV_CAPABILITY_CODE::WHvCapabilityCodeHypervisorPresent`.
const WHV_CAPABILITY_CODE_HYPERVISOR_PRESENT: i32 = 0;

pub fn machine_checks() -> Vec<Check> {
    let mut v = vec![build(), arch()];
    let whp = Whp::load();
    let present = whp.as_ref().map(|w| w.hypervisor_present());
    v.push(firmware(matches!(present, Some(Ok(true)))));
    v.push(hypervisor_platform(&whp, &present));
    v.push(partition(&whp, &present));
    v
}

pub fn free_bytes(p: &Path) -> std::io::Result<u64> {
    let w = wide(p.as_os_str());
    let mut free: u64 = 0;
    // SAFETY: NUL-terminated path; out pointer valid; others may be null.
    let ok = unsafe {
        GetDiskFreeSpaceExW(
            w.as_ptr(),
            &mut free,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        )
    };
    if ok == 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(free)
}

fn wide(s: &std::ffi::OsStr) -> Vec<u16> {
    s.encode_wide().chain(Some(0)).collect()
}

/// The real version (`GetVersionEx` is shimmed): `RtlGetVersion` from ntdll.
fn build() -> Check {
    type RtlGetVersion = unsafe extern "system" fn(*mut OSVERSIONINFOW) -> i32;
    let ntdll = wide(std::ffi::OsStr::new("ntdll.dll"));
    // SAFETY: ntdll is always loaded; the symbol has the declared signature.
    let v = unsafe {
        let m = GetModuleHandleW(ntdll.as_ptr());
        let f = GetProcAddress(m, c"RtlGetVersion".as_ptr().cast());
        f.map(|f| {
            let f: RtlGetVersion = std::mem::transmute(f);
            let mut info: OSVERSIONINFOW = std::mem::zeroed();
            info.dwOSVersionInfoSize = std::mem::size_of::<OSVERSIONINFOW>() as u32;
            (f(&mut info) == 0).then_some((
                info.dwMajorVersion,
                info.dwMinorVersion,
                info.dwBuildNumber,
            ))
        })
    };
    match v.flatten() {
        Some((ma, mi, b)) => check_build(ma, mi, b),
        None => Check::not(
            Status::Fail,
            "windows_build",
            "Windows 11",
            "RtlGetVersion unavailable",
            "Unexpected: report this machine's Windows version.",
        ),
    }
}

/// Native machine, also when this process runs emulated (x64 on Arm64).
fn arch() -> Check {
    let (mut process, mut native) = (0u16, 0u16);
    // SAFETY: current-process pseudo handle and valid out pointers.
    let ok = unsafe { IsWow64Process2(GetCurrentProcess(), &mut process, &mut native) };
    let name = match (ok != 0, native) {
        (true, IMAGE_FILE_MACHINE_AMD64) => "x64".to_string(),
        (true, IMAGE_FILE_MACHINE_ARM64) => "arm64".to_string(),
        (true, m) => format!("machine 0x{m:04x}"),
        (false, _) => format!("unknown ({})", std::io::Error::last_os_error()),
    };
    check_arch(&name)
}

/// VT-x/AMD-V enabled in firmware. With the hypervisor already running the
/// root partition does not see the feature bit, so a present hypervisor is
/// itself proof.
fn firmware(hypervisor_running: bool) -> Check {
    const ID: &str = "firmware_virtualization";
    const T: &str = "Virtualization enabled in firmware";
    if hypervisor_running {
        return Check::pass(
            ID,
            T,
            "hypervisor running (implies firmware virtualization)",
        );
    }
    // SAFETY: plain query.
    if unsafe { IsProcessorFeaturePresent(PF_VIRT_FIRMWARE_ENABLED) } != 0 {
        Check::pass(ID, T, "enabled")
    } else {
        Check::not(
            Status::Fail,
            ID,
            T,
            "virtualization (Intel VT-x / AMD-V) is disabled in firmware",
            "Enable Intel VT-x / AMD-V (often 'SVM Mode' or 'Virtualization Technology') in \
             the UEFI/BIOS setup, then restart.",
        )
    }
}

fn hypervisor_platform(whp: &Option<Whp>, present: &Option<std::io::Result<bool>>) -> Check {
    const ID: &str = "hypervisor_platform";
    const T: &str = "Windows Hypervisor Platform";
    match (whp, present) {
        (None, _) => Check::not(
            Status::Fail,
            ID,
            T,
            "WinHvPlatform.dll not found: the HypervisorPlatform feature is not enabled",
            ENABLE_WHP_FIX,
        ),
        (Some(_), Some(Ok(true))) => Check::pass(ID, T, "enabled, hypervisor present"),
        (Some(_), Some(Ok(false))) => Check::not(
            Status::Fail,
            ID,
            T,
            "feature installed but the hypervisor is not running",
            "Restart Windows if the feature was just enabled. Otherwise the hypervisor is \
             disabled at boot: run `bcdedit /set hypervisorlaunchtype auto` (admin) and restart.",
        ),
        (Some(_), Some(Err(e))) => Check::not(
            Status::Fail,
            ID,
            T,
            format!("WHvGetCapability failed: {e}"),
            ENABLE_WHP_FIX,
        ),
        (Some(_), None) => Check::not(
            Status::Fail,
            ID,
            T,
            "WinHvPlatform.dll loaded but not queried",
            ENABLE_WHP_FIX,
        ),
    }
}

/// Create and delete a WHP partition: proves this user can use WHP (no admin).
fn partition(whp: &Option<Whp>, present: &Option<std::io::Result<bool>>) -> Check {
    const ID: &str = "whp_partition";
    const T: &str = "Create a VM partition (as this user)";
    let Some(w) = whp.as_ref().filter(|_| matches!(present, Some(Ok(true)))) else {
        return Check::not(
            Status::Fail,
            ID,
            T,
            "skipped: Windows Hypervisor Platform is not available",
            "Fix 'Windows Hypervisor Platform' first.",
        );
    };
    match w.create_and_delete_partition() {
        Ok(()) => Check::pass(ID, T, "created and deleted a WHP partition"),
        Err(e) => Check::not(
            Status::Fail,
            ID,
            T,
            format!("WHvCreatePartition/WHvSetupPartition failed: {e}"),
            "Another hypervisor product may be blocking WHP, or a policy denies it to this \
             user. Check Device Guard / third-party virtualization software, then restart.",
        ),
    }
}

/// `WinHvPlatform.dll`, loaded from System32 only.
type GetCapabilityFn = unsafe extern "system" fn(i32, *mut c_void, u32, *mut u32) -> i32;
type CreateFn = unsafe extern "system" fn(*mut *mut c_void) -> i32;
type SetPropertyFn = unsafe extern "system" fn(*mut c_void, i32, *const c_void, u32) -> i32;
type PartitionFn = unsafe extern "system" fn(*mut c_void) -> i32;
type RawProc = unsafe extern "system" fn() -> isize;

struct Whp {
    module: HMODULE,
    get_capability: GetCapabilityFn,
    create: CreateFn,
    set_property: SetPropertyFn,
    setup: PartitionFn,
    delete: PartitionFn,
}

impl Whp {
    fn load() -> Option<Self> {
        let name = wide(std::ffi::OsStr::new("WinHvPlatform.dll"));
        // SAFETY: System32-only search; symbols have the documented signatures.
        unsafe {
            let m = LoadLibraryExW(
                name.as_ptr(),
                std::ptr::null_mut(),
                LOAD_LIBRARY_SEARCH_SYSTEM32,
            );
            if m.is_null() {
                return None;
            }
            macro_rules! sym {
                ($n:literal, $t:ty) => {
                    match GetProcAddress(m, concat!($n, "\0").as_ptr()) {
                        Some(f) => std::mem::transmute::<RawProc, $t>(f),
                        None => {
                            FreeLibrary(m);
                            return None;
                        }
                    }
                };
            }
            Some(Whp {
                module: m,
                get_capability: sym!("WHvGetCapability", GetCapabilityFn),
                create: sym!("WHvCreatePartition", CreateFn),
                set_property: sym!("WHvSetPartitionProperty", SetPropertyFn),
                setup: sym!("WHvSetupPartition", PartitionFn),
                delete: sym!("WHvDeletePartition", PartitionFn),
            })
        }
    }

    fn hypervisor_present(&self) -> std::io::Result<bool> {
        let mut present: i32 = 0;
        let mut written: u32 = 0;
        // SAFETY: BOOL-sized buffer for this capability code.
        let hr = unsafe {
            (self.get_capability)(
                WHV_CAPABILITY_CODE_HYPERVISOR_PRESENT,
                (&mut present as *mut i32).cast(),
                4,
                &mut written,
            )
        };
        hresult(hr).map(|()| present != 0)
    }

    fn create_and_delete_partition(&self) -> std::io::Result<()> {
        /// `WHvPartitionPropertyCodeProcessorCount`.
        const PROCESSOR_COUNT: i32 = 0x1fff;
        let mut p: *mut c_void = std::ptr::null_mut();
        // SAFETY: documented WHP sequence on a partition we own; deleted on every path.
        unsafe {
            hresult((self.create)(&mut p))?;
            let one: u32 = 1;
            let r = hresult((self.set_property)(
                p,
                PROCESSOR_COUNT,
                (&one as *const u32).cast(),
                4,
            ))
            .and_then(|()| hresult((self.setup)(p)));
            let d = hresult((self.delete)(p));
            r.and(d)
        }
    }
}

impl Drop for Whp {
    fn drop(&mut self) {
        // SAFETY: module loaded in `load`.
        unsafe { FreeLibrary(self.module) };
    }
}

fn hresult(hr: i32) -> std::io::Result<()> {
    if hr >= 0 {
        Ok(())
    } else {
        Err(std::io::Error::from_raw_os_error(hr))
    }
}
