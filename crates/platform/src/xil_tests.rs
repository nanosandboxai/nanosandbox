//! Cross-integrity tests for the Windows local endpoint (named pipes).
//!
//! The test binary re-executes itself as a child at a *lower* integrity level
//! (a duplicate of the caller's token with a lowered `TokenIntegrityLevel`,
//! started with `CreateProcessAsUserW`; lowering needs no privilege). Which
//! assertions run depends on the integrity of the test process, so the suite
//! must be run both as a normal user (Medium) and elevated (High):
//!
//! * Medium: a Low-integrity client of the same user is refused — a sandboxed
//!   process (browser, Low IL tool) must not reach the runtime's pipes.
//! * High: a Medium client reaches a High server, and a High client reaches a
//!   Medium server — an elevated helper and a normal CLI of the same user
//!   interoperate (including the server identity check).

use crate::local::{LocalListener, LocalStream};
use std::io::{BufRead, BufReader, Write};
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::path::{Path, PathBuf};
use std::ptr::{null, null_mut};
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::{LocalFree, HANDLE, WAIT_OBJECT_0};
use windows_sys::Win32::Security::Authorization::ConvertStringSidToSidW;
use windows_sys::Win32::Security::{
    DuplicateTokenEx, GetSidSubAuthority, GetSidSubAuthorityCount, GetTokenInformation,
    SecurityImpersonation, SetTokenInformation, TokenIntegrityLevel, TokenPrimary,
    SID_AND_ATTRIBUTES, TOKEN_ADJUST_DEFAULT, TOKEN_ASSIGN_PRIMARY, TOKEN_DUPLICATE,
    TOKEN_MANDATORY_LABEL, TOKEN_QUERY,
};
use windows_sys::Win32::System::Threading::{
    CreateProcessAsUserW, GetCurrentProcess, GetExitCodeProcess, OpenProcessToken,
    WaitForSingleObject, CREATE_UNICODE_ENVIRONMENT, PROCESS_INFORMATION, STARTUPINFOW,
};

const ENV_MODE: &str = "NANOSB_XIL_CHILD";
const ENV_PATH: &str = "NANOSB_XIL_PATH";

/// `SE_GROUP_INTEGRITY` (winnt.h); not in the enabled windows-sys features.
const SE_GROUP_INTEGRITY: u32 = 0x20;

const LOW: u32 = 0x1000;
const MEDIUM: u32 = 0x2000;
const HIGH: u32 = 0x3000;
/// `SECURITY_MANDATORY_SYSTEM_RID`: a service or `LocalSystem`.
const SYSTEM: u32 = 0x4000;

// Child exit codes.
const OK: u32 = 0;
const CONNECT_DENIED: u32 = 3;
const OTHER_ERROR: u32 = 4;

fn current_integrity() -> u32 {
    unsafe {
        let mut token: HANDLE = null_mut();
        assert_ne!(
            OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token),
            0
        );
        let token = OwnedHandle::from_raw_handle(token as _);
        let mut len = 0u32;
        GetTokenInformation(
            token.as_raw_handle() as _,
            TokenIntegrityLevel,
            null_mut(),
            0,
            &mut len,
        );
        let mut buf = vec![0u64; (len as usize).div_ceil(8)];
        assert_ne!(
            GetTokenInformation(
                token.as_raw_handle() as _,
                TokenIntegrityLevel,
                buf.as_mut_ptr().cast(),
                len,
                &mut len
            ),
            0
        );
        let label = &*(buf.as_ptr() as *const TOKEN_MANDATORY_LABEL);
        let n = *GetSidSubAuthorityCount(label.Label.Sid);
        *GetSidSubAuthority(label.Label.Sid, (n - 1) as u32)
    }
}

/// The child's environment block: ours plus the child mode and endpoint
/// path. Passed to the child only: set in this process, the variables
/// would make this binary's own `xil_child` (running on another test
/// thread) act as a child and exit the whole test run.
fn child_env(mode: &str, path: &Path) -> Vec<u16> {
    use std::os::windows::ffi::OsStrExt;
    let mut vars: Vec<(std::ffi::OsString, std::ffi::OsString)> = std::env::vars_os()
        .filter(|(k, _)| k != ENV_MODE && k != ENV_PATH)
        .collect();
    vars.push((ENV_MODE.into(), mode.into()));
    vars.push((ENV_PATH.into(), path.as_os_str().to_owned()));
    let mut block = Vec::new();
    for (k, v) in vars {
        block.extend(k.encode_wide());
        block.push(u16::from(b'='));
        block.extend(v.encode_wide());
        block.push(0);
    }
    block.push(0);
    block
}

/// Re-runs this test binary (only `test_name`) at integrity `rid`, with the
/// child mode and endpoint path in its environment; returns its exit code.
fn run_child_at(rid: u32, test_name: &str, mode: &str, path: &Path) -> u32 {
    let env = child_env(mode, path);
    let exe = std::env::current_exe().unwrap();
    let cmdline = format!(
        "\"{}\" --exact {test_name} --nocapture --test-threads=1",
        exe.display()
    );
    let mut cmd: Vec<u16> = cmdline.encode_utf16().chain(Some(0)).collect();
    let code = unsafe {
        let mut token: HANDLE = null_mut();
        assert_ne!(
            OpenProcessToken(
                GetCurrentProcess(),
                TOKEN_DUPLICATE | TOKEN_ADJUST_DEFAULT | TOKEN_QUERY | TOKEN_ASSIGN_PRIMARY,
                &mut token,
            ),
            0
        );
        let token = OwnedHandle::from_raw_handle(token as _);
        let mut dup: HANDLE = null_mut();
        assert_ne!(
            DuplicateTokenEx(
                token.as_raw_handle() as _,
                0,
                null(),
                SecurityImpersonation,
                TokenPrimary,
                &mut dup,
            ),
            0
        );
        let dup = OwnedHandle::from_raw_handle(dup as _);
        let sid_str: Vec<u16> = format!("S-1-16-{rid}")
            .encode_utf16()
            .chain(Some(0))
            .collect();
        let mut sid = null_mut();
        assert_ne!(ConvertStringSidToSidW(sid_str.as_ptr(), &mut sid), 0);
        let label = TOKEN_MANDATORY_LABEL {
            Label: SID_AND_ATTRIBUTES {
                Sid: sid,
                Attributes: SE_GROUP_INTEGRITY,
            },
        };
        let ok = SetTokenInformation(
            dup.as_raw_handle() as _,
            TokenIntegrityLevel,
            &label as *const _ as *const _,
            std::mem::size_of::<TOKEN_MANDATORY_LABEL>() as u32,
        );
        LocalFree(sid as _);
        assert_ne!(
            ok,
            0,
            "lower integrity: {}",
            std::io::Error::last_os_error()
        );
        let mut si: STARTUPINFOW = std::mem::zeroed();
        si.cb = std::mem::size_of::<STARTUPINFOW>() as u32;
        let mut pi: PROCESS_INFORMATION = std::mem::zeroed();
        assert_ne!(
            CreateProcessAsUserW(
                dup.as_raw_handle() as _,
                null(),
                cmd.as_mut_ptr(),
                null(),
                null(),
                0,
                CREATE_UNICODE_ENVIRONMENT,
                env.as_ptr().cast(),
                null(),
                &si,
                &mut pi,
            ),
            0,
            "CreateProcessAsUserW: {}",
            std::io::Error::last_os_error()
        );
        let process = OwnedHandle::from_raw_handle(pi.hProcess as _);
        drop(OwnedHandle::from_raw_handle(pi.hThread as _));
        assert_eq!(
            WaitForSingleObject(process.as_raw_handle() as _, 60_000),
            WAIT_OBJECT_0,
            "child timed out"
        );
        let mut code = 0u32;
        assert_ne!(
            GetExitCodeProcess(process.as_raw_handle() as _, &mut code),
            0
        );
        code
    };
    code
}

fn endpoint_path(tag: &str) -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(format!("{tag}.sock"));
    (dir, path)
}

/// Accepts one connection, answers `ping` with `pong`. Runs on a thread.
fn serve_once(listener: LocalListener) -> std::thread::JoinHandle<bool> {
    std::thread::spawn(move || {
        let Ok(stream) = listener.accept() else {
            return false;
        };
        let mut line = String::new();
        let mut reader = BufReader::new(stream.try_clone().unwrap());
        if reader.read_line(&mut line).is_err() || line.trim() != "ping" {
            return false;
        }
        let mut w = stream;
        w.write_all(b"pong\n").is_ok()
    })
}

fn ping(path: &Path) -> Result<(), std::io::Error> {
    let stream = LocalStream::connect(path)?;
    stream.set_read_timeout(Some(Duration::from_secs(10)))?;
    let mut w = stream.try_clone()?;
    w.write_all(b"ping\n")?;
    let mut line = String::new();
    BufReader::new(stream).read_line(&mut line)?;
    if line.trim() == "pong" {
        Ok(())
    } else {
        Err(std::io::Error::other(format!("bad reply {line:?}")))
    }
}

/// Re-entry point for the child process; a no-op in a normal run.
#[test]
fn xil_child() {
    let Ok(mode) = std::env::var(ENV_MODE) else {
        return;
    };
    let path = PathBuf::from(std::env::var_os(ENV_PATH).unwrap());
    let code = match mode.as_str() {
        "client" => match ping(&path) {
            Ok(()) => OK,
            Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => {
                eprintln!("xil child: connect denied: {e}");
                CONNECT_DENIED
            }
            Err(e) => {
                eprintln!("xil child: {e}");
                OTHER_ERROR
            }
        },
        "server" => match LocalListener::bind(&path) {
            Ok(listener) => {
                // Announce readiness through a marker file next to the endpoint.
                std::fs::write(path.with_extension("ready"), b"1").unwrap();
                if serve_once(listener).join().unwrap_or(false) {
                    OK
                } else {
                    OTHER_ERROR
                }
            }
            Err(e) => {
                eprintln!("xil child: bind: {e}");
                OTHER_ERROR
            }
        },
        other => panic!("unknown mode {other}"),
    };
    std::process::exit(code as i32);
}

const CHILD: &str = "xil_tests::xil_child";

#[test]
fn cross_integrity_connect() {
    let il = current_integrity();
    match il {
        MEDIUM => {
            // A Low-integrity client of the same user must be refused.
            let (_dir, path) = endpoint_path("medium-server");
            let listener = LocalListener::bind(&path).unwrap();
            let server = serve_once(listener);
            let code = run_child_at(LOW, CHILD, "client", &path);
            assert_eq!(code, CONNECT_DENIED, "Low client vs Medium server");
            // Unblock the accept so the server thread ends.
            ping(&path).unwrap();
            assert!(server.join().unwrap());
        }
        HIGH => {
            // Medium client -> High server: accepted.
            let (_dir, path) = endpoint_path("high-server");
            let listener = LocalListener::bind(&path).unwrap();
            let server = serve_once(listener);
            let code = run_child_at(MEDIUM, CHILD, "client", &path);
            assert_eq!(code, OK, "Medium client vs High server");
            assert!(server.join().unwrap());

            // High client -> Medium server: accepted.
            let (_dir2, path2) = endpoint_path("medium-server");
            let ready = path2.with_extension("ready");
            let child = {
                let path2 = path2.clone();
                std::thread::spawn(move || run_child_at(MEDIUM, CHILD, "server", &path2))
            };
            let deadline = Instant::now() + Duration::from_secs(30);
            while !ready.exists() {
                assert!(
                    Instant::now() < deadline,
                    "Medium server never became ready"
                );
                std::thread::sleep(Duration::from_millis(20));
            }
            ping(&path2).expect("High client vs Medium server");
            assert_eq!(child.join().unwrap(), OK, "Medium server child");
        }
        SYSTEM => {
            // The cases are a user's own processes at different levels; a
            // SYSTEM token lowered to Low/Medium is still LocalSystem, not a
            // user, so they do not apply. The Windows VM runs this suite
            // `--as user` (Medium) and `--as admin` (High).
            eprintln!(
                "cross_integrity_connect: running as SYSTEM integrity; \
                 run it as a user (Medium) or an elevated user (High)"
            );
        }
        other => panic!("unsupported test integrity level {other:#x}"),
    }
}
