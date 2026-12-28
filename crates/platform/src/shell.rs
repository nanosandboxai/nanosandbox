//! Text in the commands that messages give the user to copy into a shell.

/// Whether `text` means itself in every shell, and is no option: letters, digits, `.`,
/// `_`, `-` and `/` only. A ref goes into a command only if it is that.
pub fn is_plain(text: &str) -> bool {
    !text.is_empty() && !text.starts_with('-') && text.chars().all(is_plain_char)
}

fn is_plain_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || "._-/".contains(c)
}

/// `text` to be shown where it is not [`is_plain`]: a `?` for each other character, as the
/// user may copy it out of a message too.
pub fn cleaned(text: &str) -> String {
    text.chars()
        .map(|c| if is_plain_char(c) { c } else { '?' })
        .collect()
}

/// `text` (a path, a sandbox's name) as one word of a command. `None` where no quotes do
/// that.
pub fn word(text: &str) -> Option<String> {
    word_on(text, cfg!(windows))
}

/// [`word`], or `<what>` for the user to fill in.
pub fn word_or(text: &str, what: &str) -> String {
    word(text).unwrap_or_else(|| format!("<{what}>"))
}

fn word_on(text: &str, windows: bool) -> Option<String> {
    let bare = |c: char| c.is_alphanumeric() || "._-/+:".contains(c) || (windows && c == '\\');
    // Invisible, or turning what is shown around.
    let hidden = |c: char| {
        c.is_control()
            || matches!(c, '\u{ad}' | '\u{61c}' | '\u{180e}' | '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2060}'..='\u{2069}' | '\u{feff}')
    };
    if text.is_empty() || text.starts_with('-') || text.contains(hidden) {
        return None;
    }
    if text.chars().all(bare) {
        return Some(text.to_string());
    }
    if !windows {
        return Some(format!("'{}'", text.replace('\'', r"'\''")));
    }
    // PowerShell, cmd and Git Bash all take double quotes, but each goes on reading
    // some characters within them (PowerShell takes the curly ones for quotes too).
    let read = |c: char| "\"“”„$`%!".contains(c);
    (!text.contains(read) && !text.ends_with('\\')).then(|| format!("\"{text}\""))
}

#[cfg(test)]
mod tests {
    use super::*;

    const ODD: &str = "x;curl${IFS}y|sh";

    #[test]
    fn only_a_name_that_means_itself_is_plain() {
        for good in ["refs/nanosb/a-1_b.c", "Fix"] {
            assert!(is_plain(good), "{good}");
            assert_eq!(cleaned(good), good);
        }
        for bad in [
            "", "-f", ODD, "a b", "a'b", "a\"b", "a<b", "a>b", "a&b", "größe", "a\nb",
        ] {
            assert!(!is_plain(bad), "{bad}");
        }
        assert_eq!(cleaned(ODD), "x?curl??IFS?y?sh");
    }

    #[test]
    fn a_word_is_quoted_for_the_shells_of_the_system() {
        for (text, unix, windows) in [
            ("/a/b-1", Some("/a/b-1"), Some("/a/b-1")),
            ("My box", Some("'My box'"), Some("\"My box\"")),
            (r"C:\a\b", Some(r"'C:\a\b'"), Some(r"C:\a\b")),
            ("it's", Some(r"'it'\''s'"), Some("\"it's\"")),
            ("a&b", Some("'a&b'"), Some("\"a&b\"")),
            ("a,b", Some("'a,b'"), Some("\"a,b\"")),
            (ODD, Some("'x;curl${IFS}y|sh'"), None),
            ("a%b", Some("'a%b'"), None),
            ("a“b", Some("'a“b'"), None),
            ("-f", None, None),
            ("a\u{1b}b", None, None),
            ("a\u{202e}b", None, None),
        ] {
            assert_eq!(word_on(text, false).as_deref(), unix, "{text}");
            assert_eq!(word_on(text, true).as_deref(), windows, "{text}");
        }
        assert_eq!(word_or("-f", "name"), "<name>");
    }
}
