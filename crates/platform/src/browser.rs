//! Opening a web page in the user's browser. The address may come from a
//! sandbox's output, so it is checked, and no shell ever reads it.

use std::io;

/// What opens a web address on an operating system.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Opener {
    /// This program, with the address as its only argument.
    Program(&'static str),
    /// The Windows call `ShellExecuteW`, as in the desktop app. (`cmd /c start`
    /// would read `&` and `%` in the address as its own.)
    ShellExecute,
}

/// The opener on `os` ([`std::env::consts::OS`]).
pub fn opener_on(os: &str) -> Opener {
    match os {
        "macos" => Opener::Program("open"),
        "windows" => Opener::ShellExecute,
        _ => Opener::Program("xdg-open"),
    }
}

/// Parse an address that may be opened: `http(s)`, of a host, spelled as RFC 3986
/// says. Another scheme starts any program that registered it, a quote or a space
/// could end the argument in a browser's command line, and a name before the host
/// (`https://known.example@other.example`) is there to mislead.
pub fn web_url(url: &str) -> io::Result<url::Url> {
    let refused = |why: &str| io::Error::new(io::ErrorKind::InvalidInput, why.to_string());
    let spelled = |b: u8| b.is_ascii_graphic() && !b"\"<>\\^`{|}".contains(&b);
    let rest = url
        .strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"));
    let authority = rest.map(|r| r.split(['/', '?', '#']).next().unwrap_or_default());
    match authority {
        Some(authority) if !authority.is_empty() && url.bytes().all(spelled) => {
            if authority.contains('@') {
                return Err(refused("it has a user name before the host"));
            }
            url::Url::parse(url).map_err(|e| refused(&e.to_string()))
        }
        _ => Err(refused("not a web address (http or https)")),
    }
}

/// Whether a browser on `os` would open where the user sits; `set`: whether an
/// environment variable is. Linux names its display. Elsewhere the page would open
/// on the computer that somebody is connected to with SSH.
pub fn has_desktop(os: &str, set: impl Fn(&str) -> bool) -> bool {
    match os {
        "macos" | "windows" => !set("SSH_CONNECTION"),
        _ => set("DISPLAY") || set("WAYLAND_DISPLAY"),
    }
}

/// How long an opener may take to fail. One that still runs then may be the
/// browser itself.
const FAILS_WITHIN: std::time::Duration = std::time::Duration::from_secs(5);

/// Open `url` in the user's browser, once it passed [`web_url`]. Nothing is opened
/// without a desktop ([`has_desktop`]). Can take seconds: not for an event loop.
pub fn open_web_url(url: &str) -> io::Result<()> {
    web_url(url)?;
    let set = |name: &str| std::env::var_os(name).is_some_and(|v| !v.is_empty());
    if !has_desktop(std::env::consts::OS, set) {
        let why = "there is no desktop here";
        return Err(io::Error::new(io::ErrorKind::Unsupported, why));
    }
    match opener_on(std::env::consts::OS) {
        Opener::Program(program) => run(program.as_ref(), url, FAILS_WITHIN),
        Opener::ShellExecute => shell_execute(url),
    }
}

fn run(program: &std::ffi::OsStr, url: &str, within: std::time::Duration) -> io::Result<()> {
    use std::process::Stdio;
    let mut command = std::process::Command::new(program);
    command
        .arg(url)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    // A session of its own: a browser for text has no terminal to take.
    #[cfg(unix)]
    // SAFETY: `setsid` may be called between fork and exec.
    unsafe {
        use std::os::unix::process::CommandExt;
        command.pre_exec(|| match libc::setsid() {
            -1 => Err(io::Error::last_os_error()),
            _ => Ok(()),
        });
    }
    let mut child = command
        .spawn()
        .map_err(|e| io::Error::new(e.kind(), format!("{}: {e}", program.display())))?;
    let until = std::time::Instant::now() + within;
    while std::time::Instant::now() < until {
        match child.try_wait()? {
            Some(status) if status.success() => return Ok(()),
            Some(status) => {
                let why = format!("{}: {status}", program.display());
                return Err(io::Error::other(why));
            }
            None => std::thread::sleep(std::time::Duration::from_millis(50)),
        }
    }
    // Its end is waited for, so that none is left as a zombie.
    std::thread::spawn(move || child.wait());
    Ok(())
}

#[cfg(windows)]
fn shell_execute(url: &str) -> io::Result<()> {
    use windows_sys::Win32::System::Com::{
        CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE,
    };
    use windows_sys::Win32::UI::Shell::ShellExecuteW;
    use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

    let wide = |s: &str| s.encode_utf16().chain([0]).collect::<Vec<u16>>();
    let (verb, file) = (wide("open"), wide(url));
    let flags = (COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) as u32;
    // SAFETY: both strings end with a NUL and outlive the call; the other
    // pointers may be null. COM is left as often as it was entered.
    let done = unsafe {
        let com = CoInitializeEx(std::ptr::null(), flags);
        let none = std::ptr::null();
        let done = ShellExecuteW(
            std::ptr::null_mut(),
            verb.as_ptr(),
            file.as_ptr(),
            none,
            none,
            SW_SHOWNORMAL,
        );
        if com >= 0 {
            CoUninitialize();
        }
        done as isize
    };
    // 32 and below are its errors.
    match done > 32 {
        true => Ok(()),
        false => Err(io::Error::other(format!("ShellExecute: error {done}"))),
    }
}

#[cfg(not(windows))]
fn shell_execute(_url: &str) -> io::Result<()> {
    Err(io::ErrorKind::Unsupported.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_system_has_its_opener_and_none_is_a_shell() {
        assert_eq!(opener_on("macos"), Opener::Program("open"));
        assert_eq!(opener_on("linux"), Opener::Program("xdg-open"));
        assert_eq!(opener_on("windows"), Opener::ShellExecute);
    }

    #[test]
    fn only_web_addresses_are_opened() {
        for good in [
            "https://auth.example.com/oauth?a=1&b=%20x#c",
            "http://localhost:1455/cb",
            "http://[::1]:80/",
        ] {
            assert!(web_url(good).is_ok(), "{good}");
        }
        for bad in [
            "",
            "https://",
            "https:///etc/passwd",
            "file:///etc/passwd",
            "javascript:alert(1)",
            "ms-settings:privacy",
            "-a Calculator",
            " https://example.com",
            "https://example.com/a b",
            "https://example.com/\" --flag",
            "https://example.com/\nx",
            "https://example.com\\@evil.test",
            "https://exämple.com/",
            "https://example.com@evil.test/",
            "https://example.com:x@evil.test/",
            "https://example.com:99999/",
        ] {
            assert!(web_url(bad).is_err(), "{bad}");
            assert!(open_web_url(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn without_a_desktop_nothing_is_opened() {
        let with = |vars: &'static [&str]| move |name: &str| vars.contains(&name);
        assert!(has_desktop("macos", with(&[])));
        assert!(!has_desktop("macos", with(&["SSH_CONNECTION"])));
        assert!(has_desktop("windows", with(&[])));
        assert!(!has_desktop("windows", with(&["SSH_CONNECTION"])));
        assert!(!has_desktop("linux", with(&[])));
        assert!(has_desktop("linux", with(&["DISPLAY", "SSH_CONNECTION"])));
        assert!(has_desktop("linux", with(&["WAYLAND_DISPLAY"])));
    }

    /// An opener that goes on is not waited for, and its later end is no error.
    /// It has no terminal.
    #[cfg(unix)]
    #[test]
    fn an_opener_that_goes_on_is_left_to_itself() {
        use std::os::unix::fs::PermissionsExt;
        let tmp = tempfile::tempdir().unwrap();
        let (program, got) = (tmp.path().join("opener"), tmp.path().join("got"));
        let script = format!(
            "#!/bin/sh\n(: < /dev/tty) 2>/dev/null && echo tty > '{0}' || echo none > '{0}'\nexit 3\n",
            got.display()
        );
        std::fs::write(&program, script).unwrap();
        std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
        // It may take long to begin.
        let within = std::time::Duration::ZERO;
        run(program.as_os_str(), "https://example.com/", within).unwrap();
        let until = std::time::Instant::now() + std::time::Duration::from_secs(60);
        while !std::fs::read_to_string(&got).is_ok_and(|s| s.ends_with('\n')) {
            assert!(std::time::Instant::now() < until, "it never ran");
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        assert_eq!(std::fs::read_to_string(&got).unwrap(), "none\n");
    }

    /// `&`, `$()` and `;` reach the opener as they are.
    #[cfg(unix)]
    #[test]
    fn the_opener_gets_the_address_as_one_argument() {
        use std::os::unix::fs::PermissionsExt;
        let tmp = tempfile::tempdir().unwrap();
        let (program, got) = (tmp.path().join("opener"), tmp.path().join("got"));
        let script = format!(
            "#!/bin/sh\nprintf '%s|' \"$#\" \"$@\" > '{}'\n",
            got.display()
        );
        std::fs::write(&program, script).unwrap();
        std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
        let url = "https://example.com/?a=1&b=$(id);c='x'";
        run(program.as_os_str(), url, FAILS_WITHIN).unwrap();
        assert_eq!(std::fs::read_to_string(&got).unwrap(), format!("1|{url}|"));

        std::fs::write(&program, "#!/bin/sh\nexit 3\n").unwrap();
        assert!(run(program.as_os_str(), url, FAILS_WITHIN).is_err());
        assert!(run(tmp.path().join("gone").as_os_str(), url, FAILS_WITHIN).is_err());
    }
}
