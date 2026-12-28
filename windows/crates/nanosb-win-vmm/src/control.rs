//! Control channel between the owner ([`VmHandle`](crate::VmHandle)) and
//! the boot subprocess: a user-only named pipe at `<run_dir>\control`.
//!
//! One line per connection, one line back:
//! - `ping` → `pong`;
//! - `stop` → `ok`, then the boot process flushes the writable disk images
//!   to the host disk and exits with 143 ([`EXIT_GRACEFUL`]).

use std::io::{self, Read};
use std::path::{Path, PathBuf};

use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, FlushFileBuffers, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE,
    OPEN_EXISTING,
};
use windows_sys::Win32::System::Threading::{GetCurrentProcess, TerminateProcess};

use crate::error::{VmError, EXIT_GRACEFUL};
use crate::log;
use crate::pipe::{self, PipeConn, PipeListener};
use crate::spec::VmSpec;

/// Endpoint path of the control channel of a VM.
pub fn endpoint(run_dir: &Path) -> PathBuf {
    run_dir.join("control")
}

pub(crate) fn serve(spec: &VmSpec) -> Result<(), VmError> {
    let listener = PipeListener::bind(&endpoint(&spec.run_dir))
        .map_err(|e| VmError::Boot(format!("control endpoint: {e}")))?;
    let disks: Vec<PathBuf> = std::iter::once(&spec.root_disk)
        .chain(&spec.disks)
        .filter(|d| !d.read_only)
        .map(|d| d.path.clone())
        .collect();
    std::thread::Builder::new()
        .name("control".into())
        .spawn(move || loop {
            let Ok(conn) = listener.accept() else {
                std::thread::sleep(std::time::Duration::from_millis(100));
                continue;
            };
            match read_line(&conn).as_deref() {
                Ok("ping") => reply(&conn, "pong"),
                Ok("stop") => {
                    log::line("graceful stop requested");
                    for d in &disks {
                        flush(d);
                    }
                    reply(&conn, "ok");
                    // Exit at once: VMM threads are still running and must
                    // not see process teardown (atexit, DLL detach).
                    unsafe { TerminateProcess(GetCurrentProcess(), EXIT_GRACEFUL as u32) };
                }
                other => {
                    log::line(&format!("control: unexpected {other:?}"));
                    reply(&conn, "error");
                }
            }
        })?;
    Ok(())
}

fn read_line(conn: &PipeConn) -> io::Result<String> {
    let mut out = Vec::new();
    let mut b = [0u8; 1];
    while out.len() < 64 {
        if (&*conn).read(&mut b)? == 0 || b[0] == b'\n' {
            break;
        }
        out.push(b[0]);
    }
    Ok(String::from_utf8_lossy(&out).trim().to_string())
}

fn reply(conn: &PipeConn, s: &str) {
    let _ = conn.write_all_bytes(format!("{s}\n").as_bytes());
    conn.finish();
}

/// Writes the host's cached data of a disk image file to the disk.
fn flush(path: &Path) {
    let name = pipe::wide(path.as_os_str());
    let h = unsafe {
        CreateFileW(
            name.as_ptr(),
            windows_sys::Win32::Foundation::GENERIC_WRITE,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            std::ptr::null(),
            OPEN_EXISTING,
            0,
            std::ptr::null_mut(),
        )
    };
    match pipe::own(h) {
        Ok(h) => {
            use std::os::windows::io::AsRawHandle;
            if unsafe { FlushFileBuffers(h.as_raw_handle() as _) } == 0 {
                log::line(&format!(
                    "flush {}: {}",
                    path.display(),
                    io::Error::last_os_error()
                ));
            }
        }
        Err(e) => log::line(&format!("open {} for flush: {e}", path.display())),
    }
}

/// Client side: sends `cmd` to the boot process `pid` serving `run_dir` and
/// returns its answer. The server must be that process (checked with
/// `GetNamedPipeServerProcessId`).
pub(crate) fn request(run_dir: &Path, pid: u32, cmd: &str) -> io::Result<String> {
    use std::io::Write;
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::System::Pipes::GetNamedPipeServerProcessId;
    let name = pipe::endpoint_name(&endpoint(run_dir));
    let mut f = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(&name)?;
    let mut server = 0u32;
    if unsafe { GetNamedPipeServerProcessId(f.as_raw_handle() as _, &mut server) } == 0 {
        return Err(io::Error::last_os_error());
    }
    if server != pid {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!("{name} is served by pid {server}, not the VM's {pid}"),
        ));
    }
    f.write_all(format!("{cmd}\n").as_bytes())?;
    let mut out = Vec::new();
    let mut b = [0u8; 1];
    loop {
        match f.read(&mut b) {
            Ok(0) => break,
            Ok(_) if b[0] == b'\n' => break,
            Ok(_) => out.push(b[0]),
            // The server disconnects after answering.
            Err(_) => break,
        }
    }
    Ok(String::from_utf8_lossy(&out).into_owned())
}
