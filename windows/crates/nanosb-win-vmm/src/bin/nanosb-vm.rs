//! `nanosb-vm.exe --spec <vm-spec.json>`: the boot subprocess of
//! nanosb-win-vmm (one VM per process). Started by `VmCommand::spawn`.

#[cfg(windows)]
fn main() {
    nanosb_win_vmm::boot_subprocess_main()
}

#[cfg(not(windows))]
fn main() {
    eprintln!("nanosb-vm: {}", nanosb_win_vmm::VmError::Unsupported);
    std::process::exit(nanosb_win_vmm::EXIT_BOOT_FAILED);
}
