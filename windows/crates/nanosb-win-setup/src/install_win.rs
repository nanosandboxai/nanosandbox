//! [`Host`] for Windows: the user PATH in `HKCU\Environment`, the Apps &
//! features entry in `HKCU\...\Uninstall`, and removing the running
//! uninstaller itself.

use std::cell::{Cell, RefCell};
use std::ffi::{c_void, OsStr, OsString};
use std::fs;
use std::io;
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use windows_sys::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_MORE_DATA, ERROR_SUCCESS};
use windows_sys::Win32::System::Registry::{
    RegCloseKey, RegCreateKeyExW, RegDeleteKeyW, RegGetValueW, RegOpenKeyExW, RegSetValueExW, HKEY,
    HKEY_CURRENT_USER, KEY_SET_VALUE, KEY_WRITE, REG_DWORD, REG_EXPAND_SZ, REG_OPTION_NON_VOLATILE,
    REG_SZ, REG_VALUE_TYPE, RRF_NOEXPAND, RRF_RT_REG_EXPAND_SZ, RRF_RT_REG_SZ,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    SendMessageTimeoutW, HWND_BROADCAST, SMTO_ABORTIFHUNG, WM_SETTINGCHANGE,
};

use crate::install::{ArpEntry, Host, ARP_KEY};

const ENVIRONMENT: &str = "Environment";
const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const CREATE_BREAKAWAY_FROM_JOB: u32 = 0x0100_0000;

fn arp_subkey() -> String {
    format!("Software\\Microsoft\\Windows\\CurrentVersion\\Uninstall\\{ARP_KEY}")
}

fn wide(s: impl AsRef<OsStr>) -> Vec<u16> {
    s.as_ref().encode_wide().chain(Some(0)).collect()
}

fn win32(code: u32, what: &str) -> io::Result<()> {
    if code == ERROR_SUCCESS {
        Ok(())
    } else {
        let e = io::Error::from_raw_os_error(code as i32);
        Err(io::Error::new(e.kind(), format!("{what}: {e}")))
    }
}

/// A string value under HKCU, unexpanded, with its type; `None` if the
/// key or value does not exist.
fn get_string(subkey: &str, name: &str) -> io::Result<Option<(String, REG_VALUE_TYPE)>> {
    let (k, n) = (wide(subkey), wide(name));
    let mut len: u32 = 0;
    let flags = RRF_RT_REG_SZ | RRF_RT_REG_EXPAND_SZ | RRF_NOEXPAND;
    loop {
        let mut buf = vec![0u16; (len as usize).div_ceil(2).max(1)];
        let mut ty: REG_VALUE_TYPE = 0;
        let mut cb = (buf.len() * 2) as u32;
        // SAFETY: NUL-terminated names; buffer of `cb` bytes; out pointers valid.
        let rc = unsafe {
            RegGetValueW(
                HKEY_CURRENT_USER,
                k.as_ptr(),
                n.as_ptr(),
                flags,
                &mut ty,
                buf.as_mut_ptr().cast::<c_void>(),
                &mut cb,
            )
        };
        match rc {
            ERROR_SUCCESS => {
                buf.truncate(cb as usize / 2);
                while buf.last() == Some(&0) {
                    buf.pop();
                }
                let s = OsString::from_wide(&buf).into_string().map_err(|_| {
                    io::Error::new(
                        io::ErrorKind::InvalidData,
                        format!("HKCU\\{subkey}\\{name}: not Unicode"),
                    )
                })?;
                return Ok(Some((s, ty)));
            }
            ERROR_FILE_NOT_FOUND => return Ok(None),
            ERROR_MORE_DATA => len = cb + 2,
            rc => return win32(rc, &format!("read HKCU\\{subkey}\\{name}")).map(|()| None),
        }
    }
}

struct Key(HKEY);
impl Drop for Key {
    fn drop(&mut self) {
        // SAFETY: a key this process opened.
        unsafe { RegCloseKey(self.0) };
    }
}

fn create_key(subkey: &str) -> io::Result<Key> {
    let k = wide(subkey);
    let mut h: HKEY = std::ptr::null_mut();
    // SAFETY: NUL-terminated name; out pointer valid; class/security null.
    let rc = unsafe {
        RegCreateKeyExW(
            HKEY_CURRENT_USER,
            k.as_ptr(),
            0,
            std::ptr::null(),
            REG_OPTION_NON_VOLATILE,
            KEY_WRITE,
            std::ptr::null(),
            &mut h,
            std::ptr::null_mut(),
        )
    };
    win32(rc, &format!("open HKCU\\{subkey}"))?;
    Ok(Key(h))
}

fn set_string(key: &Key, name: &str, value: &str, ty: REG_VALUE_TYPE) -> io::Result<()> {
    let (n, v) = (wide(name), wide(value));
    // SAFETY: valid key; NUL-terminated name; data is `v.len() * 2` bytes.
    let rc = unsafe {
        RegSetValueExW(
            key.0,
            n.as_ptr(),
            0,
            ty,
            v.as_ptr().cast::<u8>(),
            (v.len() * 2) as u32,
        )
    };
    win32(rc, &format!("write {name}"))
}

fn set_dword(key: &Key, name: &str, value: u32) -> io::Result<()> {
    let n = wide(name);
    let b = value.to_le_bytes();
    // SAFETY: valid key; NUL-terminated name; 4 bytes of data.
    let rc = unsafe { RegSetValueExW(key.0, n.as_ptr(), 0, REG_DWORD, b.as_ptr(), 4) };
    win32(rc, &format!("write {name}"))
}

/// The real Windows host.
#[derive(Default)]
pub struct WinHost {
    /// Registry type of the user PATH as read (kept when writing it back).
    path_type: Cell<Option<REG_VALUE_TYPE>>,
    /// The running executable, moved out of `bin\` to be deleted after exit.
    parked: RefCell<Option<PathBuf>>,
}

impl WinHost {
    /// Move the running executable out of the install, into a directory
    /// on the same volume (a running image can be renamed, not deleted).
    fn park_self(&self, exe: &Path) -> io::Result<()> {
        let name = format!("nanosb-uninstall-{}.exe", std::process::id());
        let home_parent = exe.parent().and_then(Path::parent).and_then(Path::parent);
        let mut last = None;
        for dir in std::iter::once(std::env::temp_dir()).chain(home_parent.map(Path::to_path_buf)) {
            let to = dir.join(&name);
            match fs::rename(exe, &to) {
                Ok(()) => {
                    *self.parked.borrow_mut() = Some(to);
                    return Ok(());
                }
                Err(e) => last = Some(e),
            }
        }
        Err(last.unwrap_or_else(|| io::Error::other("no directory to move the uninstaller to")))
    }
}

impl Host for WinHost {
    fn user_path(&self) -> io::Result<Option<String>> {
        let v = get_string(ENVIRONMENT, "Path")?;
        self.path_type.set(v.as_ref().map(|(_, t)| *t));
        Ok(v.map(|(s, _)| s))
    }

    fn set_user_path(&self, value: &str) -> io::Result<()> {
        // A PATH that holds %VARIABLES% must stay REG_EXPAND_SZ; a new one
        // is created as Windows creates it.
        let ty = self.path_type.get().unwrap_or(REG_EXPAND_SZ);
        let k = wide(ENVIRONMENT);
        let mut h: HKEY = std::ptr::null_mut();
        // SAFETY: NUL-terminated name; out pointer valid.
        let rc = unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, k.as_ptr(), 0, KEY_SET_VALUE, &mut h) };
        win32(rc, "open HKCU\\Environment")?;
        let key = Key(h);
        set_string(&key, "Path", value, ty)?;
        drop(key);
        // New terminals started from Explorer read the new value.
        let env = wide(ENVIRONMENT);
        // SAFETY: broadcast with a NUL-terminated string that outlives the call.
        unsafe {
            SendMessageTimeoutW(
                HWND_BROADCAST,
                WM_SETTINGCHANGE,
                0,
                env.as_ptr() as isize,
                SMTO_ABORTIFHUNG,
                5000,
                std::ptr::null_mut(),
            )
        };
        Ok(())
    }

    fn register(&self, e: &ArpEntry) -> io::Result<()> {
        let key = create_key(&arp_subkey())?;
        let loc = e.install_location.to_string_lossy();
        set_string(&key, "DisplayName", "nanosandbox", REG_SZ)?;
        set_string(&key, "DisplayVersion", &e.display_version, REG_SZ)?;
        set_string(&key, "Publisher", "nanosandbox", REG_SZ)?;
        set_string(&key, "InstallLocation", &loc, REG_SZ)?;
        set_string(
            &key,
            "DisplayIcon",
            &e.display_icon.to_string_lossy(),
            REG_SZ,
        )?;
        set_string(&key, "UninstallString", &e.uninstall, REG_SZ)?;
        set_string(&key, "QuietUninstallString", &e.uninstall, REG_SZ)?;
        set_string(&key, "InstallDate", &e.install_date, REG_SZ)?;
        set_string(
            &key,
            "URLInfoAbout",
            "https://github.com/nanosandboxai/nanosandbox",
            REG_SZ,
        )?;
        set_dword(&key, "EstimatedSize", e.estimated_size_kib)?;
        set_dword(&key, "NoModify", 1)?;
        set_dword(&key, "NoRepair", 1)?;
        Ok(())
    }

    fn unregister(&self, home: &Path) -> io::Result<()> {
        let sub = arp_subkey();
        // Another install (a different home) owns the entry: leave it.
        match get_string(&sub, "InstallLocation")? {
            Some((loc, _)) if loc.to_lowercase() == home.to_string_lossy().to_lowercase() => {}
            _ => return Ok(()),
        }
        let k = wide(&sub);
        // SAFETY: NUL-terminated subkey name.
        let rc = unsafe { RegDeleteKeyW(HKEY_CURRENT_USER, k.as_ptr()) };
        if rc == ERROR_FILE_NOT_FOUND {
            return Ok(());
        }
        win32(rc, &format!("delete HKCU\\{sub}"))
    }

    fn remove_file(&self, path: &Path) -> io::Result<()> {
        let me = std::env::current_exe().and_then(fs::canonicalize).ok();
        if me.is_some() && fs::canonicalize(path).ok() == me {
            return self.park_self(path);
        }
        fs::remove_file(path)
    }

    fn finish(&self) -> io::Result<()> {
        let Some(parked) = self.parked.borrow_mut().take() else {
            return Ok(());
        };
        let (Some(dir), Some(name)) = (parked.parent(), parked.file_name()) else {
            return Ok(());
        };
        // A detached cmd deletes the moved uninstaller once this process has
        // exited (retrying for up to a minute). It runs in that directory
        // and names the file only by its plain generated name, so no path
        // text is parsed by cmd.
        let name = name.to_string_lossy();
        let script = format!(
            "/d /q /c \"for /l %i in (1,1,60) do @(del /f /q {name} 2>nul & \
             (if not exist {name} exit 0) & ping -n 2 127.0.0.1 >nul)\""
        );
        let cmd = std::env::var_os("SystemRoot")
            .map(|r| PathBuf::from(r).join("System32").join("cmd.exe"))
            .unwrap_or_else(|| PathBuf::from("cmd.exe"));
        let spawn = |flags: u32| {
            Command::new(&cmd)
                .raw_arg(&script)
                .current_dir(dir)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .creation_flags(flags)
                .spawn()
        };
        // Leave a job the caller (a package manager) may close on exit;
        // not every job allows that.
        spawn(CREATE_NO_WINDOW | CREATE_BREAKAWAY_FROM_JOB)
            .or_else(|_| spawn(CREATE_NO_WINDOW))
            .map(drop)
            .map_err(|e| {
                io::Error::new(
                    e.kind(),
                    format!("schedule removal of {}: {e}", parked.display()),
                )
            })
    }
}
