//! The boot subprocess (`nanosb-vm.exe --spec <file>`): one VM per process.
//!
//! Loads the patched `krun.dll` from the deps directory through libkrun's
//! dynamic-lookup Rust client, builds the VM from the spec and runs it. The
//! process exit code is the guest workload's exit code (krun-init reports
//! it; with a block root that needs patch 0004, i.e. the shipped
//! `krun-init`). Its stdin/stdout/stderr are the guest console.
//!
//! Failures before the guest runs: the reason goes to
//! `<run_dir>\boot-error.txt` and the process exits with
//! [`EXIT_BOOT_FAILED`]. The control channel is served only once
//! everything is prepared, right before the guest runs: the owner's
//! `VmCommand::spawn` waits for it (or for that exit) before it returns.

use std::convert::Infallible;
use std::ffi::OsString;
use std::os::windows::io::{AsRawHandle, BorrowedHandle};
use std::path::{Path, PathBuf};

use libkrun_via_libc as krun;
use libkrun_via_libc::DeviceManager;
use windows_sys::Win32::Foundation::{HANDLE, INVALID_HANDLE_VALUE};
use windows_sys::Win32::System::Console::{
    GetStdHandle, STD_ERROR_HANDLE, STD_INPUT_HANDLE, STD_OUTPUT_HANDLE,
};
use windows_sys::Win32::System::LibraryLoader::{
    LoadLibraryExW, SetDllDirectoryW, LOAD_WITH_ALTERED_SEARCH_PATH,
};

use crate::error::{VmError, EXIT_BOOT_FAILED};
use crate::limits::Limits;
use crate::spec::{ConsoleMode, DiskFormat, LogLevel, VmSpec, KRUN_DLL, KRUN_INIT, ROOT_TAG};
use crate::{bridge, control, log, pipe, share};

/// Feature bits of the virtio-net link to gvproxy (as the spike, WIN-8 #5):
/// CSUM, GUEST_CSUM, GUEST_TSO4, GUEST_UFO, HOST_TSO4, HOST_UFO.
const NET_FEATURES: u32 = (1 << 0) | (1 << 1) | (1 << 7) | (1 << 10) | (1 << 11) | (1 << 14);
/// Guest vsock CID.
const GUEST_CID: u64 = 3;
/// Guest path of the patched init; `init=` on the cmdline selects it (the
/// kernel uses the last `init=`).
const PATCHED_INIT_PATH: &str = "/init.nanosb";

/// File in the run dir holding the reason of a failed boot.
pub const BOOT_ERROR_FILE: &str = "boot-error.txt";
/// What the boot wants the user to know, a JSON array of texts
/// ([`crate::VmHandle::notices`]); absent when there is nothing.
pub const NOTICES_FILE: &str = "notices.json";
/// libkrun and boot-process log in the run dir.
pub const LOG_FILE: &str = "vm.log";
/// The spec the owner wrote for the boot subprocess.
pub const SPEC_FILE: &str = "vm-spec.json";

/// Entry point of `nanosb-vm.exe`. Never returns.
pub fn boot_subprocess_main() -> ! {
    let args: Vec<OsString> = std::env::args_os().skip(1).collect();
    let spec_path = match args.as_slice() {
        [flag, path] if flag == "--spec" => PathBuf::from(path),
        _ => {
            eprintln!("usage: nanosb-vm --spec <vm-spec.json>");
            std::process::exit(2);
        }
    };
    let spec: VmSpec = match std::fs::read(&spec_path)
        .map_err(VmError::from)
        .and_then(|b| serde_json::from_slice(&b).map_err(|e| VmError::InvalidSpec(e.to_string())))
    {
        Ok(s) => s,
        Err(e) => {
            eprintln!("nanosb-vm: {}: {e}", spec_path.display());
            std::process::exit(EXIT_BOOT_FAILED);
        }
    };
    // The spec carries the guest env, which holds the sandbox's secrets
    // (registry credentials among them): it never stays at rest once read.
    let _ = std::fs::remove_file(&spec_path);
    let _ = std::fs::create_dir_all(&spec.run_dir);
    let log_path = spec.run_dir.join(LOG_FILE);
    if let Ok(f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&log_path)
    {
        log::set(f);
    }
    let result = std::panic::catch_unwind(|| boot(&spec)).unwrap_or_else(|p| {
        let msg = p
            .downcast_ref::<String>()
            .cloned()
            .or_else(|| p.downcast_ref::<&str>().map(|s| s.to_string()))
            .unwrap_or_else(|| "panic".into());
        Err(VmError::Library(msg))
    });
    let Err(e) = result;
    log::line(&format!("boot failed: {e}"));
    // The owner wraps the reason in VmError::Boot again: store it bare.
    let reason = match &e {
        VmError::Boot(m) => m.clone(),
        other => other.to_string(),
    };
    let _ = std::fs::write(spec.run_dir.join(BOOT_ERROR_FILE), reason);
    std::process::exit(EXIT_BOOT_FAILED)
}

fn exe_dir() -> Result<PathBuf, VmError> {
    let exe = std::env::current_exe()?;
    Ok(exe.parent().map(Path::to_path_buf).unwrap_or_default())
}

/// The directory searched for krun.dll, libkrunfw.dll and krun-init.
pub(crate) fn deps_dir(spec: &VmSpec, boot_exe: &Path) -> PathBuf {
    spec.deps_dir
        .clone()
        .unwrap_or_else(|| boot_exe.parent().map(Path::to_path_buf).unwrap_or_default())
}

fn vmm(what: &str) -> impl FnOnce(krun::VmmError) -> VmError + '_ {
    move |e| VmError::Vmm(format!("{what}: {e}"))
}

fn utf8(p: &Path) -> Result<&str, VmError> {
    p.to_str()
        .ok_or_else(|| VmError::InvalidSpec(format!("path is not valid Unicode: {}", p.display())))
}

fn leak<T>(v: T) -> &'static T {
    Box::leak(Box::new(v))
}

/// A std handle of this process as a borrowed console handle, if it has one.
fn std_handle(which: u32) -> Option<BorrowedHandle<'static>> {
    let h: HANDLE = unsafe { GetStdHandle(which) };
    if h.is_null() || h == INVALID_HANDLE_VALUE {
        return None;
    }
    // The std handles stay open for the life of the process.
    Some(unsafe { BorrowedHandle::borrow_raw(h as _) })
}

fn load_krun(deps: &Path) -> Result<(), VmError> {
    // libkrun loads libkrunfw.dll by basename: let the search find it here.
    let dir = pipe::wide(deps.as_os_str());
    if unsafe { SetDllDirectoryW(dir.as_ptr()) } == 0 {
        return Err(VmError::Library(format!(
            "SetDllDirectoryW({}): {}",
            deps.display(),
            std::io::Error::last_os_error()
        )));
    }
    let dll = deps.join(KRUN_DLL);
    let name = pipe::wide(dll.as_os_str());
    let module = unsafe {
        LoadLibraryExW(
            name.as_ptr(),
            std::ptr::null_mut(),
            LOAD_WITH_ALTERED_SEARCH_PATH,
        )
    };
    let Some(module) = std::ptr::NonNull::new(module) else {
        return Err(VmError::Library(format!(
            "{}: {}",
            dll.display(),
            std::io::Error::last_os_error()
        )));
    };
    // The module stays loaded for the life of the process.
    unsafe { krun::ffi::set_library_handle(Some(module.cast())) }
        .map_err(|e| VmError::Library(e.to_string()))?;
    krun::ffi::require(&[
        krun::ffi::Symbol::KrunVmmBuilderNew,
        krun::ffi::Symbol::KrunVmmBuilderBuild,
        krun::ffi::Symbol::KrunVmmRun,
        krun::ffi::Symbol::KrunPayloadLoadKrunfw,
        krun::ffi::Symbol::KrunInitLog,
    ])
    .map_err(|e| VmError::Library(format!("{}: {e}", dll.display())))
}

fn log_level(l: LogLevel) -> krun::LogLevel {
    match l {
        LogLevel::Off => krun::LogLevel::Off,
        LogLevel::Error => krun::LogLevel::Error,
        LogLevel::Warn => krun::LogLevel::Warn,
        LogLevel::Info => krun::LogLevel::Info,
        LogLevel::Debug => krun::LogLevel::Debug,
        LogLevel::Trace => krun::LogLevel::Trace,
    }
}

/// Init configuration for the spec (argv, env, workdir, root remount, ...).
pub(crate) fn init_env(spec: &VmSpec) -> Vec<String> {
    let mut env: Vec<String> = spec.env.iter().map(|(k, v)| format!("{k}={v}")).collect();
    if !spec.env.contains_key("PATH") {
        env.push("PATH=/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin".into());
    }
    if !spec.env.contains_key("HOME") {
        env.push("HOME=/root".into());
    }
    if matches!(spec.console, ConsoleMode::Tty { .. }) && !spec.env.contains_key("TERM") {
        env.push("TERM=xterm-256color".into());
    }
    env
}

fn boot(spec: &VmSpec) -> Result<Infallible, VmError> {
    let deps = match &spec.deps_dir {
        Some(d) => d.clone(),
        None => exe_dir()?,
    };
    spec.validate(&Limits::host()?, &deps)?;
    let init_bin: &'static [u8] = Box::leak(
        std::fs::read(deps.join(KRUN_INIT))
            .map_err(|e| VmError::Boot(format!("read {}: {e}", deps.join(KRUN_INIT).display())))?
            .into_boxed_slice(),
    );
    load_krun(&deps)?;
    log::line(&format!(
        "deps {}; spec {} vCPU {} MiB",
        deps.display(),
        spec.cpus,
        spec.memory_mib
    ));

    // libkrun's log shares our log file.
    if let Ok(f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(spec.run_dir.join(LOG_FILE))
    {
        let f = leak(f);
        let h = unsafe { BorrowedHandle::borrow_raw(f.as_raw_handle()) };
        krun::init_log(
            Some(h),
            log_level(spec.log_level),
            krun::LogStyle::Never,
            krun::LogOptions::NO_ENV,
        )
        .map_err(vmm("init_log"))?;
    }

    // Shares: nanosandbox's own directories get POSIX names, which on NTFS
    // need per-directory case sensitivity (WIN-71). Any other directory, the
    // user's, only has to be readable; it is never changed (see share.rs).
    let mut notices = Vec::new();
    for s in &spec.shares {
        let prep_error = |e: std::io::Error| {
            VmError::Boot(format!(
                "prepare share {} ({}): {e}",
                s.tag,
                s.host_path.display()
            ))
        };
        if s.read_only {
            share::check_readable(&s.host_path).map_err(prep_error)?;
            log::line(&format!("share {}: read-only, left as it is", s.tag));
        } else if !s.case_sensitive {
            share::check_readable(&s.host_path).map_err(prep_error)?;
            let back = share::put_back_interrupted(&s.host_path);
            log::line(&format!(
                "share {}: left as it is{}",
                s.tag,
                match back.dirs {
                    0 => String::new(),
                    n => format!(", {n} directories put back together"),
                }
            ));
            for notice in &back.notices {
                log::line(notice);
            }
            notices.extend(back.notices);
        } else {
            let (seen, changed) =
                share::make_tree_case_sensitive(&s.host_path).map_err(prep_error)?;
            log::line(&format!(
                "share {}: {seen} directories, {changed} made case-sensitive",
                s.tag
            ));
        }
    }

    if !notices.is_empty() {
        let text = serde_json::to_vec(&notices).unwrap_or_default();
        // In the log in any case: no start fails for a notice.
        if let Err(e) = std::fs::write(spec.run_dir.join(NOTICES_FILE), text) {
            log::line(&format!("{NOTICES_FILE}: {e}"));
        }
    }

    // Init: NullFs root carrying init, which remounts /dev/vda as "/".
    let argv: Vec<&str> = spec.command.iter().map(String::as_str).collect();
    let env = init_env(spec);
    let env_refs: Vec<&str> = env.iter().map(String::as_str).collect();
    let rlimits: Vec<&str> = spec.rlimits.iter().map(String::as_str).collect();
    let mut b = krun_init::Config::builder()
        .args(&argv)
        .env(&env_refs)
        .rlimits(&rlimits)
        .workdir(spec.workdir.as_deref().unwrap_or("/"))
        .set_root_disk_remount(
            "/dev/vda",
            Some("ext4"),
            if spec.root_disk.read_only {
                Some("ro,noload")
            } else {
                None
            },
        );
    if spec.net.is_some() {
        b = b.dhcp(true);
    }
    let init: &'static krun_init::Config = leak(b.build());

    let mut payload = krun::Payload::load_krunfw().map_err(vmm("load libkrunfw.dll"))?;
    log::line("libkrunfw loaded");
    let mut overlay = krun::FsOverlay::new();
    for d in ["dev", "proc", "sys", "newroot"] {
        overlay.add_dir(d, 0o040_755).map_err(vmm("overlay"))?;
    }
    init.apply(&mut overlay, &mut payload)
        .map_err(|e| VmError::Vmm(format!("init: {e}")))?;
    // The patched init (0004, 0005, 0026) replaces the one embedded by krun-init-blob:
    // same config file, last `init=` wins.
    overlay
        .add_file(PATCHED_INIT_PATH, init_bin, 0o755, true)
        .map_err(vmm("overlay init"))?;
    payload.append_cmdline(&format!("init={PATCHED_INIT_PATH}"));
    let mut rootfs = krun::FsDevice::new_null(ROOT_TAG).map_err(vmm("root fs"))?;
    rootfs.set_overlay(overlay);

    // Console on this process's std handles.
    let (stdin, stdout, stderr) = (
        std_handle(STD_INPUT_HANDLE),
        std_handle(STD_OUTPUT_HANDLE),
        std_handle(STD_ERROR_HANDLE),
    );
    let mut cb = krun::ConsoleDevice::builder();
    match spec.console {
        ConsoleMode::Pipes => cb
            .add_default_console(stdin, stdout, stderr)
            .map_err(vmm("console"))?,
        ConsoleMode::Tty { cols, rows } => {
            // Port 0 is hvc0, the kernel console and init's stdio: the
            // workload gets it as its controlling terminal.
            cb.add_inout_port("tty", stdin, stdout, Some(&krun::TermSize { cols, rows }))
                .map_err(vmm("console"))?;
        }
    }
    let console = cb.build().map_err(vmm("console"))?;

    let mut devices = krun::MmioDeviceManager::new();
    devices.add(rootfs);
    devices.add(console);
    devices.add(krun::BalloonDevice::new().map_err(vmm("balloon"))?);
    devices.add(krun::RngDevice::new().map_err(vmm("rng"))?);
    for (i, d) in std::iter::once(&spec.root_disk)
        .chain(&spec.disks)
        .enumerate()
    {
        let id = format!("vd{}", (b'a' + i as u8) as char);
        let format = match d.format {
            DiskFormat::Raw => krun::DiskFormat::Raw,
            DiskFormat::Qcow2 => krun::DiskFormat::Qcow2,
            DiskFormat::Vmdk => krun::DiskFormat::Vmdk,
        };
        let mut blk = krun::BlockDevice::new(&id, utf8(&d.path)?, format)
            .map_err(|e| VmError::Vmm(format!("disk {}: {e}", d.path.display())))?;
        blk.set_read_only(d.read_only);
        devices.add(blk);
    }
    for s in &spec.shares {
        let path = utf8(&s.host_path)?;
        let fs = if s.read_only {
            krun::FsDevice::new_read_only(&s.tag, path)
        } else {
            krun::FsDevice::new(&s.tag, path)
        };
        devices.add(fs.map_err(vmm("share"))?);
    }
    // The vsock device is always present: it also carries host time to
    // krun-init (timesync, patch 0003), which keeps the guest clock right
    // after a pause.
    let mut vsock =
        krun::VsockDevice::new(GUEST_CID, krun::TsiFlags::empty()).map_err(vmm("vsock"))?;
    for br in &spec.vsock {
        let unix = spec.unix_socket_path(br.guest_port);
        let _ = std::fs::remove_file(&unix);
        vsock.add_unix_port(br.guest_port, utf8(&unix)?, true);
        bridge::serve(&br.endpoint, unix.clone())
            .map_err(|e| VmError::Boot(format!("vsock endpoint {}: {e}", br.endpoint.display())))?;
        log::line(&format!(
            "vsock {} <- {} ({})",
            br.guest_port,
            br.endpoint.display(),
            unix.display()
        ));
    }
    devices.add(vsock);
    if let Some(net) = &spec.net {
        devices.add(
            krun::NetDevice::new_unixstream_path(
                "eth0",
                utf8(&net.socket)?,
                &net.mac,
                NET_FEATURES,
                krun::NetFlags::empty(),
            )
            .map_err(vmm("net"))?,
        );
    }

    let vmm_ = krun::VmmBuilder::new()
        .vcpus(spec.cpus)
        .map_err(vmm("vcpus"))?
        .ram_mib(spec.memory_mib)
        .map_err(vmm("memory"))?
        .payload(payload)
        .devices(devices)
        .build()
        .map_err(vmm("build"))?;
    log::line("VMM built");

    control::serve(spec)?;
    log::line("running");
    vmm_.run();
    Err(VmError::Boot("libkrun returned from run".into()))
}
