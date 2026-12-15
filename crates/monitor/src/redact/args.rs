//! Sensitive argument positions and `key=value` pairs.

use super::{is_sensitive_name, Hit, RedactKind, Redactor};

/// `name=value` where the name is a run of identifier / flag characters. A
/// quoted value never spans a line break: an unclosed quote ends at the line
/// end, so it cannot swallow (or, in a stream, hide) the lines after it.
/// Spaces or tabs after `=` are skipped (`PASSWORD= hunter2`).
const KEY_VALUE: &str = r#"([A-Za-z0-9_.-]+)=[ \t]*("[^"\r\n]*"?\S*|'[^'\r\n]*'?\S*|\S+)"#;

/// Flags ending in these name a location, not a secret.
fn is_path_flag(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    ["-file", "-path", "-dir", "_file", "_path", "_dir"]
        .iter()
        .any(|s| lower.ends_with(s))
}

fn is_secret_flag(name: &str) -> bool {
    is_sensitive_name(name) && !is_path_flag(name)
}

fn is_name_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-')
}

/// `NAME=value` pairs with a sensitive name, anywhere in free text. The value of
/// a pair whose name is not sensitive is walked once for an inner pair
/// (`--env=API_KEY=x`): linear, no recursion.
pub(super) fn scan_text(r: &Redactor, input: &str, hits: &mut Vec<Hit>) {
    scan_json(r, input, hits);
    for c in re!(KEY_VALUE).captures_iter(input) {
        let (Some(name), Some(value)) = (c.get(1), c.get(2)) else {
            continue;
        };
        if !is_secret_flag(name.as_str()) {
            scan_nested(r, input, (value.start(), value.end()), name.start(), hits);
            continue;
        }
        // A quoted value is tagged by its content, so it correlates with the bare secret.
        let inner = value.as_str().trim_matches(|ch| ch == '"' || ch == '\'');
        let mut hit = r
            .hit(RedactKind::Arg, input, value.start(), value.end())
            .with_ctx(name.start());
        hit.ph = r.placeholder(RedactKind::Arg, inner.as_bytes());
        hits.push(hit);
    }
}

/// Walks the `=` separators of `input[vs..ve]` left to right; the first one whose
/// preceding name is sensitive redacts everything after it (up to the closing
/// quote when the value is quoted).
fn scan_nested(
    r: &Redactor,
    input: &str,
    (vs, ve): (usize, usize),
    ctx: usize,
    hits: &mut Vec<Hit>,
) {
    let v = &input[vs..ve];
    let quote = v.chars().next().filter(|c| matches!(c, '"' | '\''));
    for (p, _) in v.match_indices('=') {
        let name_start = v[..p]
            .char_indices()
            .rev()
            .find(|(_, c)| !is_name_char(*c))
            .map_or(0, |(i, c)| i + c.len_utf8());
        if name_start == p || !is_secret_flag(&v[name_start..p]) {
            continue;
        }
        let start = vs + p + 1;
        let closed = quote.is_some_and(|q| v.len() > 1 && v.ends_with(q));
        let end = if closed { ve - 1 } else { ve };
        if start < end {
            hits.push(r.hit(RedactKind::Arg, input, start, end).with_ctx(ctx));
        }
        return;
    }
}

/// `"name": "value"` JSON pairs with a sensitive name: the value is replaced,
/// quotes and name kept. A JSON string cannot hold a raw line break, so name
/// and value never span lines, and a value with no closing quote ends at the
/// line end (it is still replaced).
fn scan_json(r: &Redactor, input: &str, hits: &mut Vec<Hit>) {
    for c in re!(r#""([^"\\\r\n]+)"\s*:\s*"((?:[^"\\\r\n]|\\[^\r\n])*)"?"#).captures_iter(input) {
        let (Some(name), Some(value)) = (c.get(1), c.get(2)) else {
            continue;
        };
        if is_secret_flag(name.as_str()) && !value.is_empty() {
            let ctx = c.get(0).map_or(name.start(), |m| m.start());
            hits.push(
                r.hit(RedactKind::Arg, input, value.start(), value.end())
                    .with_ctx(ctx),
            );
        }
    }
}

fn basename(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

impl Redactor {
    /// `name=rest` as one argv element (`--password=a b`, `DB_PASSWORD=x`,
    /// `--env=API_KEY=x`): follows the chain of `name=` prefixes and replaces
    /// everything after the first sensitive one. Iterative; None when nothing
    /// needs replacing.
    fn redact_pair(&self, s: &str) -> Option<String> {
        let mut pos = 0;
        loop {
            let rest = &s[pos..];
            let n = rest.find(|c: char| !is_name_char(c))?;
            if n == 0 || !rest[n..].starts_with('=') {
                return None;
            }
            let value_start = pos + n + 1;
            if is_secret_flag(&rest[..n]) {
                if value_start >= s.len() {
                    return None;
                }
                let prefix = self.redact_str(&s[..value_start]);
                let ph = self.placeholder(RedactKind::Arg, &s.as_bytes()[value_start..]);
                return Some(format!("{prefix}{ph}"));
            }
            pos = value_start;
        }
    }

    /// Redact an argv vector: `redact_str` on each element, then positional rules.
    pub fn redact_argv(&self, argv: &[String]) -> Vec<String> {
        let mut out: Vec<String> = argv.iter().map(|a| self.redact_str(a)).collect();
        let tool = argv.first().map(|a| basename(a)).unwrap_or("");
        let docker_login = tool == "docker" && argv.iter().any(|a| a == "login");
        let arg = |v: &str| self.placeholder(RedactKind::Arg, v.as_bytes());
        let mut i = 1;
        while i < argv.len() {
            let a = argv[i].as_str();
            let next = argv.get(i + 1).map(String::as_str);
            if let Some(pair) = self.redact_pair(a) {
                out[i] = pair;
                i += 1;
                continue;
            }
            if let Some(rest) = a.strip_prefix("--user=").filter(|_| tool == "curl") {
                out[i] = format!("--user={}", arg(rest));
                i += 1;
                continue;
            }
            // `-pSECRET` / `-uUSER:PASS` attached forms.
            if let Some(rest) = a
                .strip_prefix("-p")
                .filter(|s| !s.is_empty() && tool == "mysql")
            {
                if !rest.starts_with('-') {
                    out[i] = format!("-p{}", arg(rest));
                }
            } else if let Some(rest) = a
                .strip_prefix("-u")
                .filter(|s| !s.is_empty() && tool == "curl")
            {
                out[i] = format!("-u{}", arg(rest));
            }
            let takes_secret = match a {
                "-p" => matches!(tool, "mysql" | "psql" | "sshpass" | "htpasswd") || docker_login,
                "-u" | "--user" => tool == "curl",
                _ => a.starts_with("--") && !a.contains('=') && is_secret_flag(a),
            };
            if takes_secret {
                // Another flag in the next position means this one took no value.
                let may_be_empty = !(a == "-p" || a == "-u");
                if let Some(n) = next.filter(|n| may_be_empty || !n.is_empty()) {
                    if !(a.starts_with("--") && n.starts_with("--")) {
                        out[i + 1] = arg(n);
                        i += 1;
                    }
                }
            } else if matches!(a, "-H" | "--header") {
                if let Some(n) = next {
                    out[i + 1] = self.redact_header(n, &out[i + 1]);
                    i += 1;
                }
            } else if let Some(h) = a.strip_prefix("--header=") {
                out[i] = format!(
                    "--header={}",
                    self.redact_header(h, &out[i]["--header=".len()..])
                );
            }
            i += 1;
        }
        out
    }

    /// A header value: the format rules already ran (`redacted`); a sensitive
    /// header name that no rule caught has its whole value replaced.
    fn redact_header(&self, raw: &str, redacted: &str) -> String {
        if redacted.contains("[REDACTED:") {
            return redacted.to_string();
        }
        match raw.split_once(':') {
            Some((name, value)) if is_secret_flag(name.trim()) && !value.trim().is_empty() => {
                format!(
                    "{name}: {}",
                    self.placeholder(RedactKind::Arg, value.trim().as_bytes())
                )
            }
            _ => redacted.to_string(),
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::redact::{RedactKind, Redactor};

    fn r() -> Redactor {
        Redactor::new([7u8; 32])
    }
    fn v(a: &[&str]) -> Vec<String> {
        a.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn key_value_and_flags() {
        let out = r().redact_argv(&v(&[
            "tool",
            "--api-token",
            "tok-12345",
            "--password=pw-999",
            "DB_PASSWORD=pw-abc",
            "--verbose",
        ]));
        assert_eq!(out[1], "--api-token");
        assert!(out[2].starts_with("[REDACTED:arg:"));
        assert!(out[3].starts_with("--password=[REDACTED:arg:"));
        assert!(out[4].starts_with("DB_PASSWORD=[REDACTED:arg:"));
        assert_eq!(out[5], "--verbose");
    }

    #[test]
    fn tool_specific_short_flags() {
        let out = r().redact_argv(&v(&[
            "/usr/bin/curl",
            "-u",
            "bob:pw12345",
            "-H",
            "Cookie: sid=abcdef",
            "https://x.test/",
        ]));
        assert!(out[2].starts_with("[REDACTED:arg:"));
        assert!(out[4].starts_with("Cookie: [REDACTED:cookie:"));
        let out = r().redact_argv(&v(&["mysql", "-p", "rootpw1"]));
        assert!(out[2].starts_with("[REDACTED:arg:"));
        let out = r().redact_argv(&v(&["grep", "-p", "pattern"]));
        assert_eq!(out[2], "pattern");
    }

    #[test]
    fn more_positional_rules() {
        let out = r().redact_argv(&v(&["mysql", "-psecretpw1", "db"]));
        assert!(out[1].starts_with("-p[REDACTED:arg:"), "{out:?}");
        assert_eq!(out[2], "db");
        let out = r().redact_argv(&v(&["docker", "login", "-u", "me", "-p", "dockerpw1"]));
        assert!(out[5].starts_with("[REDACTED:arg:"), "{out:?}");
        assert_eq!(out[3], "me");
        let out = r().redact_argv(&v(&["docker", "run", "-p", "80:80"]));
        assert_eq!(out[3], "80:80");
        let out = r().redact_argv(&v(&["curl", "-H", "X-Api-Key: abc123xyz"]));
        assert!(out[2].starts_with("X-Api-Key: [REDACTED:arg:"), "{out:?}");
        let out = r().redact_argv(&v(&[
            "curl",
            "--header=Authorization: Bearer abcdefghijklmnopqr",
        ]));
        assert!(!out[1].contains("abcdefghij"), "{out:?}");
        // Sensitive flag at the end of argv or followed by another flag.
        let out = r().redact_argv(&v(&["tool", "--token"]));
        assert_eq!(out[1], "--token");
        let out = r().redact_argv(&v(&["tool", "--token", "--verbose"]));
        assert_eq!(out[2], "--verbose");
    }

    #[test]
    fn path_flags_keep_their_value() {
        let out = r().redact_argv(&v(&["tool", "--token-file", "/run/secrets/tok"]));
        assert_eq!(out[2], "/run/secrets/tok");
        let out = r().redact_argv(&v(&["tool", "--key-path=/etc/k", "--cache-dir", "/x"]));
        assert_eq!(out[1], "--key-path=/etc/k");
        assert_eq!(out[2], "--cache-dir");
        assert_eq!(out[3], "/x");
    }

    #[test]
    fn key_value_in_free_text() {
        let out = r().redact_str("export API_KEY=abc123 && run");
        let ph = r().placeholder(RedactKind::Arg, b"abc123");
        assert_eq!(out, format!("export API_KEY={ph} && run"));
        let out = r().redact_str(r#"PASSWORD="my secret pass" next"#);
        assert!(!out.contains("secret pass"), "{out}");
        assert!(out.ends_with(" next"), "{out}");
        // Shell-style concatenation after a closing quote is part of the value.
        let out = r().redact_str("PASSWORD='a b'cd next");
        assert!(!out.contains("cd") && out.ends_with(" next"), "{out}");
        assert_eq!(r().redact_str("name=value"), "name=value");
        assert_eq!(r().redact_str("TOKEN="), "TOKEN=");
        let out = r().redact_str("x=1 SECRET_KEY=zz99ZZ99");
        assert!(out.starts_with("x=1 SECRET_KEY=[REDACTED:arg:"), "{out}");
    }

    #[test]
    fn spaces_in_sensitive_pair_values_argv() {
        let r = r();
        let ph = |s: &str| r.placeholder(RedactKind::Arg, s.as_bytes());
        let out = r.redact_argv(&v(&["tool", "--password=my secret pass"]));
        assert_eq!(out[1], format!("--password={}", ph("my secret pass")));
        let out = r.redact_argv(&v(&["env", "DB_PASSWORD=a b c"]));
        assert_eq!(out[1], format!("DB_PASSWORD={}", ph("a b c")));
    }

    #[test]
    fn nested_pairs_argv_and_text() {
        let r = r();
        let ph = |s: &str| r.placeholder(RedactKind::Arg, s.as_bytes());
        for (arg, name, val) in [
            ("--env=API_KEY=s3cr3t", "--env=API_KEY=", "s3cr3t"),
            (
                "--from-literal=password=hunter2",
                "--from-literal=password=",
                "hunter2",
            ),
            ("--set=db.password=x", "--set=db.password=", "x"),
        ] {
            let out = r.redact_argv(&v(&["tool", arg]));
            assert_eq!(out[1], format!("{name}{}", ph(val)), "argv {arg}");
            let out = r.redact_str(&format!("run {arg} now"));
            assert_eq!(out, format!("run {name}{} now", ph(val)), "text {arg}");
        }
    }

    #[test]
    fn hostile_repetition_is_linear() {
        for input in ["a=".repeat(200_000), "--x=".repeat(100_000)] {
            let t = std::time::Instant::now();
            let _ = r().redact_str(&input);
            let _ = r().redact_argv(&[String::from("tool"), input.clone()]);
            assert!(t.elapsed().as_secs_f64() < 5.0, "{:?}", t.elapsed());
        }
    }

    #[test]
    fn quoted_nested_value_extends_to_closing_quote() {
        let r = r();
        let ph = r.placeholder(RedactKind::Arg, b"my secret pass");
        let out = r.redact_str(r#"run --env="API_KEY=my secret pass" now"#);
        assert_eq!(out, format!(r#"run --env="API_KEY={ph}" now"#));
        let out = r.redact_str("run --env='API_KEY=my secret pass' now");
        assert_eq!(out, format!("run --env='API_KEY={ph}' now"));
    }

    #[test]
    fn known_secret_in_pair_name_is_redacted() {
        let r = r();
        r.add_secret("known-secret-value");
        let sec = r.redact_str("known-secret-value");
        let ph = r.placeholder(RedactKind::Arg, b"v");
        let out = r.redact_argv(&v(&["tool", "KEY_known-secret-value=v"]));
        assert_eq!(out[1], format!("KEY_{sec}={ph}"));
    }

    #[test]
    fn curl_user_forms() {
        let r = r();
        let ph = |s: &str| r.placeholder(RedactKind::Arg, s.as_bytes());
        let out = r.redact_argv(&v(&["curl", "--user=bob:pw", "-ubob:pw2"]));
        assert_eq!(out[1], format!("--user={}", ph("bob:pw")));
        assert_eq!(out[2], format!("-u{}", ph("bob:pw2")));
    }

    #[test]
    fn json_style_pairs() {
        let out = r().redact_str(r#"{"password": "hunter2pw", "user": "bob"}"#);
        assert!(!out.contains("hunter2pw"), "{out}");
        assert!(out.starts_with(r#"{"password": "[REDACTED:arg:"#), "{out}");
        assert!(out.ends_with(r#", "user": "bob"}"#), "{out}");
        let out = r().redact_str(r#"x "api_token":"tok-12345" y"#);
        assert!(!out.contains("tok-12345"), "{out}");
        assert!(
            out.starts_with(r#"x "api_token":"[REDACTED:arg:"#) && out.ends_with(r#"]" y"#),
            "{out}"
        );
        let out = r().redact_str(r#"{"token_file": "/run/secrets/t"}"#);
        assert!(out.contains("/run/secrets/t"), "{out}");
    }

    #[test]
    fn known_secret_tag_matches_positional_arg_tag() {
        let r = r();
        r.add_secret("hunter2hunter2");
        let a = r.redact_argv(&v(&["tool", "--password", "hunter2hunter2"]));
        let b = r.redact_str("hunter2hunter2");
        let tag = |s: &str| s.rsplit(':').next().unwrap().to_string();
        assert_eq!(tag(&a[2]), tag(&b));
    }
}
