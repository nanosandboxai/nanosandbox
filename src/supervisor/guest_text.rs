//! Text that comes out of a sandbox and ends up in `state.json`, a terminal or
//! a notification: notices of the boot, the VM's last log lines, the Docker
//! status. A guest may write anything there, so it is cleaned once, here.

/// Longest text kept, in characters.
pub const MAX_CHARS: usize = 300;
/// Most notices kept of one boot.
pub const MAX_NOTICES: usize = 20;
/// Most bytes read of a file the guest wrote.
pub const MAX_BYTES: usize = 64 * 1024;

/// `text` as one plain line: no control characters (escape sequences, line
/// breaks), none that change the direction of what follows, at most
/// [`MAX_CHARS`] characters. The joiners U+200C and U+200D stay: Persian, Indic
/// scripts and combined emoji need them.
pub fn clean(text: &str) -> String {
    clean_to(text, MAX_CHARS)
}

/// [`clean`] for a line whose end says the most, as the cause of an error does: a long
/// one loses its middle.
pub fn clean_middle(text: &str) -> String {
    let line = clean_to(text, usize::MAX);
    let long = line.chars().count();
    if long <= MAX_CHARS {
        return line;
    }
    let end = MAX_CHARS / 2;
    let start: String = line.chars().take(MAX_CHARS - end).collect();
    let rest: String = line.chars().skip(long - end).collect();
    format!("{}…{rest}", start.trim_end())
}

fn clean_to(text: &str, most: usize) -> String {
    let mut out = String::new();
    let mut kept = 0;
    for c in text.chars() {
        let c = if is_unsafe(c) { ' ' } else { c };
        if c == ' ' && (out.is_empty() || out.ends_with(' ')) {
            continue;
        }
        if kept == most {
            out.push('…');
            break;
        }
        out.push(c);
        kept += 1;
    }
    out.trim_end().to_string()
}

fn is_unsafe(c: char) -> bool {
    c.is_control()
        || c.is_whitespace()
        || matches!(c, '\u{200b}' | '\u{200e}'..='\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2060}'..='\u{206f}' | '\u{feff}')
}

/// A file the guest wrote, read over its exec channel; `None` when it is not
/// there, the agent does not answer, or it is longer than [`MAX_BYTES`].
pub fn read_file(client: &runtime::exec::ExecClient, path: &str) -> Option<Vec<u8>> {
    // One byte more tells a longer one.
    let body = client.fs_read(path, Some(0), Some(MAX_BYTES as u64 + 1));
    body.ok().filter(|b| b.len() <= MAX_BYTES)
}

/// The notices in `json`, cleaned; none when it is too long or no list.
pub fn notices(json: &[u8]) -> Vec<String> {
    if json.len() > MAX_BYTES {
        return Vec::new();
    }
    let all: Vec<String> = serde_json::from_slice(json).unwrap_or_default();
    clean_all(all)
}

/// Each text cleaned, empty ones left out, at most [`MAX_NOTICES`].
pub fn clean_all(texts: Vec<String>) -> Vec<String> {
    texts
        .iter()
        .map(|t| clean(t))
        .filter(|t| !t.is_empty())
        .take(MAX_NOTICES)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_control_characters_survive() {
        let noisy = "\x1b]0;title\x07 a\r\nb\x1b[2J\u{9b}31m\u{202e}c\t\t d ";
        let c = clean(noisy);
        assert_eq!(c, "]0;title a b [2J 31m c d");
        assert!(!c.chars().any(char::is_control));
        assert_eq!(clean("plain, with ž and 漢字"), "plain, with ž and 漢字");
        assert_eq!(clean("\x1b\n"), "");
        for joined in ["می\u{200c}خواهم", "क्\u{200d}ष", "👩\u{200d}💻"] {
            assert_eq!(clean(joined), joined);
        }
    }

    #[test]
    fn length_and_number_are_bounded() {
        let cause = format!("copy to /{}: Is a\x1b directory", "é".repeat(5000));
        let cut = clean_middle(&cause);
        assert_eq!(cut.chars().count(), MAX_CHARS + 1);
        assert!(cut.starts_with("copy to /é") && cut.ends_with("é: Is a directory"));
        assert_eq!(clean_middle("a\nb "), "a b");
        let long = clean(&"x".repeat(5000));
        assert_eq!(long.chars().count(), MAX_CHARS + 1);
        let many: Vec<String> = (0..100).map(|i| format!("n{i}\x1b[1m")).collect();
        let n = notices(&serde_json::to_vec(&many).unwrap());
        assert_eq!((n.len(), n[0].as_str()), (MAX_NOTICES, "n0 [1m"));
        assert!(notices(b"not json").is_empty());
        let huge = serde_json::to_vec(&vec!["y".repeat(MAX_BYTES)]).unwrap();
        assert!(notices(&huge).is_empty());
    }
}
