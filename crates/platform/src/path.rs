//! Path helpers for comparing and showing paths.
//!
//! - [`simplify`] undoes the `\\?\` (verbatim) form that `canonicalize`
//!   returns on Windows, when the plain form names the same file.
//! - [`expand_home`] expands a leading `~`.

use std::path::{Path, PathBuf};

/// `path` without a `\\?\` prefix where that is safe (Windows):
/// `\\?\C:\x` becomes `C:\x` and `\\?\UNC\server\share\x` becomes
/// `\\server\share\x`. The prefix stays when the plain form would name
/// another file or not work: over 259 characters, a reserved device name
/// (`CON`, `NUL`, `COM1`, …), a trailing dot or space, a `.` / `..` / empty
/// component, a character invalid in plain paths (including `/`), or a
/// non-drive verbatim path (`\\?\Volume{…}`). Same rules as the `dunce`
/// crate. A separator at the end goes with the prefix. On Unix the path is
/// returned unchanged.
///
/// To compare two paths, compare what `canonicalize` returned: of two that belong
/// together one may keep the prefix and the other not.
pub fn simplify(path: &Path) -> PathBuf {
    #[cfg(windows)]
    if let Some(plain) = path.to_str().and_then(strip_verbatim) {
        return PathBuf::from(plain);
    }
    path.to_path_buf()
}

/// Whether `inner` is `outer` or below it, by their names: with a `\\\\?\\` prefix
/// (Windows) or without, which of two paths that belong together only one may have
/// ([`simplify`]).
pub fn is_in(inner: &Path, outer: &Path) -> bool {
    let short = |p: &Path| match p.to_str().filter(|_| cfg!(windows)) {
        Some(s) => PathBuf::from(without_prefix(s)),
        None => p.to_path_buf(),
    };
    short(inner).starts_with(short(outer))
}

/// `path` without the prefix, whether the short form can be used or not.
#[cfg_attr(not(windows), allow(dead_code))]
fn without_prefix(path: &str) -> String {
    match path.strip_prefix(r"\\?\UNC\") {
        Some(share) => format!(r"\\{share}"),
        None => path.strip_prefix(r"\\?\").unwrap_or(path).to_string(),
    }
}

/// Expands a leading `~` in `s` to `home`: `~`, `~/x` and, on Windows,
/// `~\x`. Anything else (`~user`, `x/~`, an absolute path) is returned as
/// a path unchanged.
pub fn expand_home(s: &str, home: &Path) -> PathBuf {
    if s == "~" {
        return home.to_path_buf();
    }
    let rest = s.strip_prefix("~/").or_else(|| {
        if cfg!(windows) {
            s.strip_prefix('~')
                .filter(|r| r.starts_with('\\'))
                .map(|r| &r[1..])
        } else {
            None
        }
    });
    match rest {
        Some(r) => {
            let r = r.trim_start_matches(|c| c == '/' || (cfg!(windows) && c == '\\'));
            if r.is_empty() {
                home.to_path_buf()
            } else {
                home.join(r)
            }
        }
        None => PathBuf::from(s),
    }
}

/// Longest plain path that works without long-path opt-in (`MAX_PATH`
/// minus the terminating NUL), in UTF-16 units.
const MAX_PLAIN: usize = 259;

/// The plain form of a verbatim (`\\?\`) path string, if it names the same
/// file; see [`simplify`]. Pure string logic, so it is tested on every OS.
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) fn strip_verbatim(s: &str) -> Option<String> {
    // One separator at the end says nothing, but after a drive or a share.
    let root = |name: &str| {
        let share = name.strip_prefix(r"\\?\UNC\");
        name.ends_with([':', '\\']) || share.is_some_and(|s| s.split('\\').count() < 3)
    };
    let s = s.strip_suffix('\\').filter(|n| !root(n)).unwrap_or(s);
    let plain = if let Some(rest) = s.strip_prefix(r"\\?\UNC\") {
        let mut parts = rest.splitn(3, '\\');
        let (server, share) = (parts.next()?, parts.next()?);
        if !valid_component(server) || !valid_component(share) {
            return None;
        }
        if let Some(tail) = parts.next() {
            if !valid_tail(tail) {
                return None;
            }
        }
        format!(r"\\{rest}")
    } else {
        let rest = s.strip_prefix(r"\\?\")?;
        let b = rest.as_bytes();
        if b.len() < 3 || !b[0].is_ascii_alphabetic() || b[1] != b':' || b[2] != b'\\' {
            return None;
        }
        if !valid_tail(&rest[3..]) {
            return None;
        }
        rest.to_string()
    };
    (plain.encode_utf16().count() <= MAX_PLAIN).then_some(plain)
}

/// The part after `C:\` (may be empty).
fn valid_tail(tail: &str) -> bool {
    tail.is_empty() || tail.split('\\').all(valid_component)
}

fn valid_component(c: &str) -> bool {
    if c.is_empty() || c == "." || c == ".." || c.ends_with('.') || c.ends_with(' ') {
        return false;
    }
    if c.chars()
        .any(|ch| (ch as u32) < 0x20 || matches!(ch, '/' | ':' | '<' | '>' | '"' | '|' | '?' | '*'))
    {
        return false;
    }
    !is_reserved(c)
}

/// `CON`, `PRN`, `AUX`, `NUL`, `CONIN$`, `CONOUT$`, `COM0-9`, `LPT0-9` (also
/// with ¹²³), with any extension: Win32 maps these to devices in a plain
/// path.
fn is_reserved(c: &str) -> bool {
    let stem = c.split('.').next().unwrap_or(c).trim_end_matches(' ');
    let upper = stem.to_ascii_uppercase();
    match upper.as_str() {
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$" => true,
        _ => {
            let mut chars = upper.chars();
            let prefix: String = chars.by_ref().take(3).collect();
            let digit = chars.next();
            chars.next().is_none()
                && (prefix == "COM" || prefix == "LPT")
                && digit.is_some_and(|d| d.is_ascii_digit() || matches!(d, '¹' | '²' | '³'))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::{Path, PathBuf};

    /// A path over 260 characters with spaces and non-ASCII components,
    /// relative (no root), using `sep`.
    fn long_tail(sep: &str) -> String {
        let mut parts = vec!["a b".to_string(), "é".to_string()];
        while parts.join(sep).len() < 300 {
            parts.push("long component é x".to_string());
        }
        parts.join(sep)
    }

    // The Windows string rules run on every OS; the Path-level behaviour
    // is tested per OS below.

    #[test]
    fn strip_verbatim_drive_and_unc() {
        assert_eq!(strip_verbatim(r"\\?\C:\x").as_deref(), Some(r"C:\x"));
        assert_eq!(strip_verbatim(r"\\?\c:\").as_deref(), Some(r"c:\"));
        assert_eq!(
            strip_verbatim(r"\\?\UNC\server\share\x").as_deref(),
            Some(r"\\server\share\x")
        );
        assert_eq!(
            strip_verbatim(r"\\?\C:\a b\é\x").as_deref(),
            Some(r"C:\a b\é\x")
        );
    }

    /// `join("")` puts a separator at the end; it names the same folder.
    #[test]
    fn strip_verbatim_takes_a_separator_at_the_end() {
        for (path, plain) in [
            (r"\\?\C:\x\", r"C:\x"),
            (r"\\?\C:\a b\x\", r"C:\a b\x"),
            (r"\\?\C:\", r"C:\"),
            (r"\\?\UNC\server\share\x\", r"\\server\share\x"),
            (r"\\?\UNC\server\share\", r"\\server\share\"),
        ] {
            assert_eq!(strip_verbatim(path).as_deref(), Some(plain), "{path}");
        }
        // The longest plain path, with one and without.
        let most = format!(r"C:\{}", "x".repeat(MAX_PLAIN - 3));
        for path in [format!(r"\\?\{most}"), format!(r"\\?\{most}\")] {
            assert_eq!(strip_verbatim(&path), Some(most.clone()));
        }
        for path in [r"\\?\C:\x\\", r"\\?\C:\\", r"\\?\C:\x.\", r"\\?\C:\nul\"] {
            assert_eq!(strip_verbatim(path), None, "{path}");
        }
    }

    #[test]
    fn two_paths_are_compared_without_the_prefix() {
        let long = format!(r"C:\{}", long_tail(r"\"));
        assert_eq!(without_prefix(&format!(r"\\?\{long}")), long);
        assert_eq!(without_prefix(r"\\?\UNC\s\x\y"), r"\\s\x\y");
        assert_eq!(without_prefix(r"C:\x"), r"C:\x");
        #[cfg(windows)]
        {
            let deep = PathBuf::from(format!(r"\\?\{long}"));
            assert!(is_in(&deep, Path::new(r"C:\a b")));
            assert!(!is_in(&deep, Path::new(r"C:\a")));
        }
        assert!(is_in(Path::new("/a/b"), Path::new("/a")));
        assert!(is_in(Path::new("/a"), Path::new("/a")));
        assert!(!is_in(Path::new("/ab"), Path::new("/a")));
    }

    #[test]
    fn strip_verbatim_leaves_plain_paths() {
        assert_eq!(strip_verbatim(r"C:\x"), None);
        assert_eq!(strip_verbatim(r"\\server\share\x"), None);
        assert_eq!(strip_verbatim("/usr/bin"), None);
        assert_eq!(strip_verbatim(r"\\.\pipe\x"), None);
    }

    #[test]
    fn strip_verbatim_keeps_prefix_when_the_plain_form_would_differ() {
        // Too long for the plain (MAX_PATH) form.
        let long = format!(r"\\?\C:\{}", long_tail(r"\"));
        assert_eq!(strip_verbatim(&long), None);
        // Meaningful only verbatim: reserved names, trailing dots/spaces,
        // `.`/`..` and `/` are literal there but rewritten in plain form.
        for p in [
            r"\\?\C:\a\CON",
            r"\\?\C:\a\nul.txt",
            r"\\?\C:\a\CONIN$",
            r"\\?\C:\a\conout$.log",
            r"\\?\C:\a\COM1",
            r"\\?\C:\a.",
            r"\\?\C:\a \b",
            r"\\?\C:\a\..\b",
            r"\\?\C:\a\.\b",
            r"\\?\C:\a/b",
            r"\\?\C:\a\\b",
            r"\\?\C:\a:b",
            r"\\?\C:",
            r"\\?\Volume{0b1c2d3e-0000-0000-0000-100000000000}\x",
            r"\\?\GLOBALROOT\Device\x",
            r"\\?\UNC\server",
        ] {
            assert_eq!(strip_verbatim(p), None, "{p}");
        }
        // A name that merely starts with a reserved word is fine.
        assert_eq!(
            strip_verbatim(r"\\?\C:\a\console").as_deref(),
            Some(r"C:\a\console")
        );
        assert_eq!(
            strip_verbatim(r"\\?\C:\a\conin").as_deref(),
            Some(r"C:\a\conin")
        );
    }

    #[cfg(windows)]
    #[test]
    fn simplify_on_windows() {
        assert_eq!(simplify(Path::new(r"\\?\C:\x")), PathBuf::from(r"C:\x"));
        assert_eq!(
            simplify(Path::new(r"\\?\UNC\server\share\x")),
            PathBuf::from(r"\\server\share\x")
        );
        let long = format!(r"C:\{}", long_tail(r"\"));
        assert_eq!(simplify(Path::new(&long)), PathBuf::from(&long));
        let long_verbatim = format!(r"\\?\{long}");
        assert_eq!(
            simplify(Path::new(&long_verbatim)),
            PathBuf::from(&long_verbatim)
        );
        // canonicalize gives the verbatim form; simplify undoes it.
        let dir = tempfile::tempdir().unwrap();
        let canon = std::fs::canonicalize(dir.path()).unwrap();
        assert!(canon.as_os_str().to_string_lossy().starts_with(r"\\?\"));
        let plain = simplify(&canon);
        assert!(!plain.as_os_str().to_string_lossy().starts_with(r"\\?\"));
        assert_eq!(std::fs::canonicalize(&plain).unwrap(), canon);
    }

    #[cfg(unix)]
    #[test]
    fn simplify_is_identity_on_unix() {
        for p in ["/a b/é/x", r"\\?\C:\x", "rel/x", "/"] {
            assert_eq!(simplify(Path::new(p)), PathBuf::from(p));
        }
    }

    #[test]
    fn expand_home_forms() {
        let home = Path::new(if cfg!(windows) {
            r"C:\Users\Mé Ünï"
        } else {
            "/home/mé ünï"
        });
        assert_eq!(expand_home("~", home), home);
        assert_eq!(expand_home("~/x", home), home.join("x"));
        assert_eq!(expand_home("~/", home), home);
        assert_eq!(expand_home("~user/x", home), PathBuf::from("~user/x"));
        assert_eq!(expand_home("x/~", home), PathBuf::from("x/~"));
        assert_eq!(expand_home("", home), PathBuf::from(""));
        #[cfg(windows)]
        {
            assert_eq!(expand_home(r"~\x", home), home.join("x"));
            assert_eq!(expand_home(r"~\a b\é", home), home.join(r"a b\é"));
            assert_eq!(expand_home(r"C:\x", home), PathBuf::from(r"C:\x"));
        }
        #[cfg(unix)]
        {
            // `\` is an ordinary character in a Unix file name.
            assert_eq!(expand_home(r"~\x", home), PathBuf::from(r"~\x"));
            assert_eq!(expand_home("/x", home), PathBuf::from("/x"));
        }
    }

    #[test]
    fn home_relative_paths_round_trip() {
        let (home, sep) = if cfg!(windows) {
            (Path::new(r"C:\Users\Mé Ünï"), r"\")
        } else {
            (Path::new("/home/mé ünï"), "/")
        };
        for tail in ["x".to_string(), format!("a b{sep}é{sep}x"), long_tail(sep)] {
            let short = format!("~{sep}{tail}");
            let full = expand_home(&short, home);
            assert!(full.starts_with(home), "{}", full.display());
            assert_eq!(simplify(&full), full);
        }
    }
}
