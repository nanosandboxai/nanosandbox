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

/// Open `url` in the user's browser, once it passed [`web_url`]. Waits for
/// the opener, which can take as long as the browser runs: not for an event loop.
pub fn open_web_url(url: &str) -> io::Result<()> {
    web_url(url)?;
    match opener_on(std::env::consts::OS) {
        Opener::Program(program) => run(program.as_ref(), url),
        Opener::ShellExecute => shell_execute(url),
    }
}

fn run(program: &std::ffi::OsStr, url: &str) -> io::Result<()> {
    use std::process::Stdio;
    let status = std::process::Command::new(program)
        .arg(url)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map_err(|e| io::Error::new(e.kind(), format!("{}: {e}", program.display())))?;
    match status.success() {
        true => Ok(()),
        false => Err(io::Error::other(format!("{}: {status}", program.display()))),
    }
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
        run(program.as_os_str(), url).unwrap();
        assert_eq!(std::fs::read_to_string(&got).unwrap(), format!("1|{url}|"));

        std::fs::write(&program, "#!/bin/sh\nexit 3\n").unwrap();
        assert!(run(program.as_os_str(), url).is_err());
        assert!(run(tmp.path().join("gone").as_os_str(), url).is_err());
    }
}
