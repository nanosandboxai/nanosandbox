//! A minimal terminal for tests: runs a program inside a Windows
//! pseudoconsole (ConPTY, what Windows Terminal uses), renders its output
//! with a vt100 parser, and sends keys, pastes and resizes the way Windows
//! Terminal does.
#![allow(dead_code)]

use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, WAIT_OBJECT_0};
use windows_sys::Win32::Storage::FileSystem::{ReadFile, WriteFile};
use windows_sys::Win32::System::Console::{
    ClosePseudoConsole, CreatePseudoConsole, ResizePseudoConsole, COORD, HPCON,
};
use windows_sys::Win32::System::Pipes::CreatePipe;
use windows_sys::Win32::System::Threading::{
    CreateProcessW, DeleteProcThreadAttributeList, GetExitCodeProcess,
    InitializeProcThreadAttributeList, TerminateProcess, UpdateProcThreadAttribute,
    WaitForSingleObject, CREATE_UNICODE_ENVIRONMENT, EXTENDED_STARTUPINFO_PRESENT,
    LPPROC_THREAD_ATTRIBUTE_LIST, PROCESS_INFORMATION, PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE,
    STARTF_USESTDHANDLES, STARTUPINFOEXW,
};

struct Shared {
    parser: vt100::Parser,
    raw: Vec<u8>,
    eof: bool,
}

/// A program running in a pseudoconsole.
pub struct ConPty {
    hpc: HPCON,
    input: HANDLE,
    process: HANDLE,
    shared: Arc<Mutex<Shared>>,
    reader: Option<std::thread::JoinHandle<()>>,
    closed: bool,
}

// The handles are used from one test thread; the reader owns its own handle.
unsafe impl Send for ConPty {}

fn wide(s: &OsStr) -> Vec<u16> {
    s.encode_wide().chain(Some(0)).collect()
}

fn quote(arg: &str) -> String {
    if !arg.is_empty() && !arg.contains([' ', '\t', '"']) {
        return arg.to_string();
    }
    let mut out = String::from("\"");
    let mut backslashes = 0;
    for c in arg.chars() {
        match c {
            '\\' => backslashes += 1,
            '"' => {
                out.push_str(&"\\".repeat(backslashes * 2 + 1));
                out.push('"');
                backslashes = 0;
            }
            _ => {
                out.push_str(&"\\".repeat(backslashes));
                out.push(c);
                backslashes = 0;
            }
        }
    }
    out.push_str(&"\\".repeat(backslashes * 2));
    out.push('"');
    out
}

impl ConPty {
    /// Start `program args...` in a `cols`x`rows` pseudoconsole, in `cwd`,
    /// with the current environment plus `env`.
    pub fn spawn(
        program: &Path,
        args: &[&str],
        cwd: &Path,
        env: &[(&str, &OsStr)],
        cols: u16,
        rows: u16,
    ) -> ConPty {
        unsafe {
            let (mut in_read, mut in_write): (HANDLE, HANDLE) =
                (std::ptr::null_mut(), std::ptr::null_mut());
            let (mut out_read, mut out_write): (HANDLE, HANDLE) =
                (std::ptr::null_mut(), std::ptr::null_mut());
            assert!(CreatePipe(&mut in_read, &mut in_write, std::ptr::null(), 0) != 0);
            assert!(CreatePipe(&mut out_read, &mut out_write, std::ptr::null(), 0) != 0);
            let mut hpc: HPCON = 0;
            let hr = CreatePseudoConsole(
                COORD {
                    X: cols as i16,
                    Y: rows as i16,
                },
                in_read,
                out_write,
                0,
                &mut hpc,
            );
            assert!(hr >= 0, "CreatePseudoConsole: 0x{hr:08x}");
            // The pseudoconsole holds its own references.
            CloseHandle(in_read);
            CloseHandle(out_write);

            let mut size = 0usize;
            InitializeProcThreadAttributeList(std::ptr::null_mut(), 1, 0, &mut size);
            let mut list_buf = vec![0u8; size];
            let list = list_buf.as_mut_ptr() as LPPROC_THREAD_ATTRIBUTE_LIST;
            assert!(InitializeProcThreadAttributeList(list, 1, 0, &mut size) != 0);
            assert!(
                UpdateProcThreadAttribute(
                    list,
                    0,
                    PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE as usize,
                    hpc as *const core::ffi::c_void,
                    std::mem::size_of::<HPCON>(),
                    std::ptr::null_mut(),
                    std::ptr::null(),
                ) != 0
            );
            let mut si: STARTUPINFOEXW = std::mem::zeroed();
            si.StartupInfo.cb = std::mem::size_of::<STARTUPINFOEXW>() as u32;
            // Without this a child of a process whose stdio is redirected
            // (cargo test) would inherit those handles, not the console's.
            si.StartupInfo.dwFlags = STARTF_USESTDHANDLES;
            si.lpAttributeList = list;

            let mut line = quote(&program.to_string_lossy());
            for a in args {
                line.push(' ');
                line.push_str(&quote(a));
            }
            let mut line_w = wide(OsStr::new(&line));
            // Environment block: current env with overrides, sorted.
            let mut vars: std::collections::BTreeMap<String, std::ffi::OsString> =
                std::env::vars_os()
                    .map(|(k, v)| {
                        (k.to_string_lossy().to_uppercase(), {
                            let mut s = k.clone();
                            s.push("=");
                            s.push(v);
                            s
                        })
                    })
                    .collect();
            for (k, v) in env {
                let mut s = std::ffi::OsString::from(*k);
                s.push("=");
                s.push(v);
                vars.insert(k.to_uppercase(), s);
            }
            let mut block: Vec<u16> = Vec::new();
            for s in vars.values() {
                block.extend(s.encode_wide());
                block.push(0);
            }
            block.push(0);
            let cwd_w = wide(cwd.as_os_str());
            let mut pi: PROCESS_INFORMATION = std::mem::zeroed();
            let ok = CreateProcessW(
                std::ptr::null(),
                line_w.as_mut_ptr(),
                std::ptr::null(),
                std::ptr::null(),
                0,
                EXTENDED_STARTUPINFO_PRESENT | CREATE_UNICODE_ENVIRONMENT,
                block.as_ptr() as *const core::ffi::c_void,
                cwd_w.as_ptr(),
                &si.StartupInfo,
                &mut pi,
            );
            assert!(
                ok != 0,
                "CreateProcessW {line}: {}",
                std::io::Error::last_os_error()
            );
            DeleteProcThreadAttributeList(list);
            CloseHandle(pi.hThread);

            let shared = Arc::new(Mutex::new(Shared {
                parser: vt100::Parser::new(rows, cols, 0),
                raw: Vec::new(),
                eof: false,
            }));
            let sh = shared.clone();
            let out = out_read as usize;
            let reader = std::thread::spawn(move || {
                let mut buf = vec![0u8; 16384];
                loop {
                    let mut n = 0u32;
                    let ok = ReadFile(
                        out as HANDLE,
                        buf.as_mut_ptr(),
                        buf.len() as u32,
                        &mut n,
                        std::ptr::null_mut(),
                    );
                    if ok == 0 || n == 0 {
                        break;
                    }
                    let mut s = sh.lock().unwrap();
                    s.parser.process(&buf[..n as usize]);
                    s.raw.extend_from_slice(&buf[..n as usize]);
                }
                sh.lock().unwrap().eof = true;
                CloseHandle(out as HANDLE);
            });
            ConPty {
                hpc,
                input: in_write,
                process: pi.hProcess,
                shared,
                reader: Some(reader),
                closed: false,
            }
        }
    }

    /// Bytes typed into the terminal (VT input, as Windows Terminal sends).
    pub fn send(&self, bytes: &[u8]) {
        let mut off = 0;
        while off < bytes.len() {
            let mut n = 0u32;
            let ok = unsafe {
                WriteFile(
                    self.input,
                    bytes[off..].as_ptr(),
                    (bytes.len() - off) as u32,
                    &mut n,
                    std::ptr::null_mut(),
                )
            };
            assert!(
                ok != 0,
                "write to pseudoconsole: {}",
                std::io::Error::last_os_error()
            );
            off += n as usize;
        }
    }

    /// Type text one key at a time (a short pause between keys).
    pub fn type_text(&self, s: &str) {
        for c in s.chars() {
            let mut b = [0u8; 4];
            self.send(c.encode_utf8(&mut b).as_bytes());
            std::thread::sleep(Duration::from_millis(15));
        }
    }

    /// Type a line and press Enter.
    pub fn type_line(&self, s: &str) {
        self.type_text(s);
        std::thread::sleep(Duration::from_millis(50));
        self.send(b"\r");
    }

    /// Paste like Windows Terminal: wrapped in bracketed-paste markers when
    /// the application enabled mode 2004, raw otherwise.
    pub fn paste(&self, text: &str) {
        let bracketed = self
            .shared
            .lock()
            .unwrap()
            .parser
            .screen()
            .bracketed_paste();
        let mut b = Vec::new();
        if bracketed {
            b.extend_from_slice(b"\x1b[200~");
        }
        b.extend_from_slice(text.replace('\n', "\r").as_bytes());
        if bracketed {
            b.extend_from_slice(b"\x1b[201~");
        }
        self.send(&b);
    }

    pub fn bracketed_paste_enabled(&self) -> bool {
        self.shared
            .lock()
            .unwrap()
            .parser
            .screen()
            .bracketed_paste()
    }

    /// Resize the terminal (and the renderer).
    pub fn resize(&self, cols: u16, rows: u16) {
        let hr = unsafe {
            ResizePseudoConsole(
                self.hpc,
                COORD {
                    X: cols as i16,
                    Y: rows as i16,
                },
            )
        };
        assert!(hr >= 0, "ResizePseudoConsole: 0x{hr:08x}");
        self.shared
            .lock()
            .unwrap()
            .parser
            .screen_mut()
            .set_size(rows, cols);
    }

    /// The rendered screen, one line per row (trailing blanks trimmed).
    pub fn screen(&self) -> String {
        let g = self.shared.lock().unwrap();
        let (_, cols) = g.parser.screen().size();
        let rows: Vec<String> = g
            .parser
            .screen()
            .rows(0, cols)
            .map(|r| r.trim_end().to_string())
            .collect();
        rows.join("\n")
    }

    pub fn size(&self) -> (u16, u16) {
        self.shared.lock().unwrap().parser.screen().size()
    }

    /// Whether the screen is the alternate screen.
    pub fn alternate_screen(&self) -> bool {
        self.shared
            .lock()
            .unwrap()
            .parser
            .screen()
            .alternate_screen()
    }

    /// Everything the program wrote, as text.
    pub fn raw(&self) -> String {
        String::from_utf8_lossy(&self.shared.lock().unwrap().raw).into_owned()
    }

    /// Wait until the screen satisfies `pred`; panics with the screen.
    #[track_caller]
    pub fn wait_screen(&self, secs: u64, what: &str, pred: impl Fn(&str) -> bool) -> String {
        let deadline = Instant::now() + Duration::from_secs(secs);
        loop {
            let s = self.screen();
            if pred(&s) {
                return s;
            }
            if let Some(code) = self.exit_code() {
                panic!(
                    "program exited ({code}) while waiting for {what}; screen:\n{s}\nraw tail:\n{}",
                    tail(&self.raw(), 3000)
                );
            }
            if Instant::now() > deadline {
                panic!("timed out after {secs}s waiting for {what}; screen:\n{s}");
            }
            std::thread::sleep(Duration::from_millis(200));
        }
    }

    /// Wait for text on screen.
    #[track_caller]
    pub fn wait_text(&self, secs: u64, text: &str) -> String {
        self.wait_screen(secs, &format!("{text:?} on screen"), |s| s.contains(text))
    }

    /// The exit code, once the program has exited.
    pub fn exit_code(&self) -> Option<u32> {
        unsafe {
            if WaitForSingleObject(self.process, 0) != WAIT_OBJECT_0 {
                return None;
            }
            let mut code = 0u32;
            GetExitCodeProcess(self.process, &mut code);
            Some(code)
        }
    }

    /// Wait for the program to exit.
    #[track_caller]
    pub fn wait_exit(&self, secs: u64) -> u32 {
        let deadline = Instant::now() + Duration::from_secs(secs);
        loop {
            if let Some(c) = self.exit_code() {
                return c;
            }
            if Instant::now() > deadline {
                panic!(
                    "program did not exit within {secs}s; screen:\n{}",
                    self.screen()
                );
            }
            std::thread::sleep(Duration::from_millis(200));
        }
    }

    fn close(&mut self) {
        if self.closed {
            return;
        }
        self.closed = true;
        unsafe {
            if self.exit_code().is_none() {
                TerminateProcess(self.process, 1);
            }
            CloseHandle(self.input);
            // Closing the pseudoconsole ends the reader's ReadFile.
            ClosePseudoConsole(self.hpc);
            CloseHandle(self.process);
        }
        if let Some(r) = self.reader.take() {
            let _ = r.join();
        }
    }
}

impl Drop for ConPty {
    fn drop(&mut self) {
        self.close();
    }
}

pub fn tail(s: &str, n: usize) -> &str {
    let mut start = s.len().saturating_sub(n);
    while !s.is_char_boundary(start) {
        start += 1;
    }
    &s[start..]
}

// Keys as VT input.
pub const ENTER: &[u8] = b"\r";
pub const TAB: &[u8] = b"\t";
pub const BACKTAB: &[u8] = b"\x1b[Z";
pub const ESC: &[u8] = b"\x1b";
pub const UP: &[u8] = b"\x1b[A";
pub const DOWN: &[u8] = b"\x1b[B";
pub const BACKSPACE: &[u8] = b"\x7f";

/// Ctrl+<letter> (`ctrl(b'g')` = 0x07).
pub fn ctrl(letter: u8) -> Vec<u8> {
    vec![letter.to_ascii_lowercase() - b'a' + 1]
}
