//! Audit of stored logs: re-runs the token-format layer over every stored file.

use crate::reader::ActivityReader;
use crate::redact::{RedactKind, Redactor};
use crate::writer::CRITICAL_FILE;
use regex::Regex;
use std::io::{self, BufRead, BufReader};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

/// Stored alongside the activity log and scanned like it.
const FINDINGS_FILE: &str = "findings.jsonl";

/// One secret-shaped value found stored unredacted. Carries no matched text.
#[derive(Debug, PartialEq, Eq)]
pub struct ScanHit {
    /// File name inside the activity directory.
    pub file: String,
    /// 1-based line number.
    pub line: u64,
    pub kind: RedactKind,
}

fn placeholder_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(
            r"\[REDACTED:(?:secret|apikey|jwt|pem|bearer|cookie|userinfo|query|arg|pattern):[0-9a-f]{8}\]",
        )
        .expect("static placeholder regex")
    })
}

/// Findings in one line, one per merged group of overlapping format hits. A hit
/// lying entirely inside a well-formed placeholder is the placeholder itself.
fn scan_line(line: &str) -> Vec<RedactKind> {
    let holders: Vec<Range<usize>> = placeholder_re()
        .find_iter(line)
        .map(|m| m.range())
        .collect();
    let inside = |r: &Range<usize>| holders.iter().any(|h| h.start <= r.start && r.end <= h.end);
    let mut groups: Vec<(RedactKind, Range<usize>)> = Vec::new();
    // `find_formats` is sorted by start, then longest first.
    for (kind, range) in Redactor::find_formats(line) {
        if kind == RedactKind::Arg || inside(&range) {
            continue;
        }
        match groups.last_mut() {
            Some((_, last)) if range.start <= last.end => last.end = last.end.max(range.end),
            _ => groups.push((kind, range)),
        }
    }
    groups.into_iter().map(|(k, _)| k).collect()
}

/// Every string (keys included) of a JSON value, unescaped.
fn collect_strings<'a>(v: &'a serde_json::Value, out: &mut Vec<&'a str>) {
    match v {
        serde_json::Value::String(s) => out.push(s),
        serde_json::Value::Array(a) => a.iter().for_each(|x| collect_strings(x, out)),
        serde_json::Value::Object(m) => {
            for (k, x) in m {
                out.push(k);
                collect_strings(x, out);
            }
        }
        _ => {}
    }
}

/// A JSONL line is scanned string by string (JSON syntax around a placeholder
/// must not extend a match); a line that does not parse is scanned raw.
fn scan_jsonl_line(line: &str) -> Vec<RedactKind> {
    match serde_json::from_str::<serde_json::Value>(line.trim_end()) {
        Ok(v) => {
            let mut strings = Vec::new();
            collect_strings(&v, &mut strings);
            strings.into_iter().flat_map(scan_line).collect()
        }
        Err(_) => scan_line(line),
    }
}

fn scan_file(dir: &Path, name: &str, out: &mut Vec<ScanHit>) -> io::Result<()> {
    let mut rd = BufReader::new(std::fs::File::open(dir.join(name))?);
    let mut buf = Vec::new();
    let mut line = 0u64;
    let jsonl = name.ends_with(".jsonl");
    loop {
        buf.clear();
        if rd.read_until(b'\n', &mut buf)? == 0 {
            return Ok(());
        }
        line += 1;
        let text = String::from_utf8_lossy(&buf);
        let kinds = if jsonl {
            scan_jsonl_line(&text)
        } else {
            scan_line(&text)
        };
        for kind in kinds {
            out.push(ScanHit {
                file: name.to_owned(),
                line,
                kind,
            });
        }
    }
}

/// Re-runs the format layer over every stored file in the activity directory:
/// `activity.jsonl`, rotated segments, `critical.jsonl`, `findings.jsonl` and
/// `pty-*.log`. A hit means something secret-shaped is stored unredacted. The
/// matched text is never returned. Only well-formed placeholders are exempt.
pub fn scan_dir(dir: &Path) -> io::Result<Vec<ScanHit>> {
    let mut names: Vec<String> = ActivityReader::open(dir)?
        .segments()
        .iter()
        .filter_map(|p: &PathBuf| p.file_name()?.to_str().map(str::to_owned))
        .collect();
    let mut others = Vec::new();
    for e in std::fs::read_dir(dir)? {
        let e = e?;
        let Ok(name) = e.file_name().into_string() else {
            continue;
        };
        let wanted = name == CRITICAL_FILE
            || name == FINDINGS_FILE
            || (name.starts_with("pty-") && name.ends_with(".log"));
        if wanted && e.file_type()?.is_file() {
            others.push(name);
        }
    }
    others.sort();
    names.extend(others);
    let mut out = Vec::new();
    for name in &names {
        scan_file(dir, name, &mut out)?;
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::event::{kind, RawEvent, Source};
    use crate::writer::{ActivityWriter, WriterOptions};

    fn write_events(d: &Path, fields: &[(&'static str, serde_json::Value)]) {
        let r = Redactor::new([7u8; 32]);
        let mut w = ActivityWriter::open(d, WriterOptions::default()).unwrap();
        for (k, v) in fields {
            w.append(r.apply(RawEvent::new(Source::Proc, kind::PROC_EXEC).field(k, v.clone())))
                .unwrap();
        }
    }

    const TOKEN: &str = "ghp_0123456789abcdefghijABCDEFGHIJ0123";

    fn hit(file: &str, line: u64, kind: RedactKind) -> ScanHit {
        ScanHit {
            file: file.into(),
            line,
            kind,
        }
    }

    #[test]
    fn clean_log_has_no_hits() {
        let d = tempfile::tempdir().unwrap();
        let r = Redactor::new([7u8; 32]);
        let mut w = ActivityWriter::open(d.path(), WriterOptions::default()).unwrap();
        w.append(r.apply(RawEvent::new(Source::Proc, kind::PROC_EXEC).field(
            "argv",
            serde_json::json!(["x", "sk-ant-api03-AAAAAAAAAAAAAAAAAAAAAAAA"]),
        )))
        .unwrap();
        assert_eq!(scan_dir(d.path()).unwrap(), vec![]);
    }

    #[test]
    fn planted_token_is_reported_without_its_text() {
        let d = tempfile::tempdir().unwrap();
        std::fs::write(d.path().join("pty-s1.log"), format!("ok\nleak {TOKEN}\n")).unwrap();
        let hits = scan_dir(d.path()).unwrap();
        assert_eq!(hits, vec![hit("pty-s1.log", 2, RedactKind::ApiKey)]);
        assert!(!format!("{hits:?}").contains("ghp_"));
    }

    #[test]
    fn fake_placeholder_does_not_hide_a_token() {
        let d = tempfile::tempdir().unwrap();
        std::fs::write(
            d.path().join("pty-s1.log"),
            format!("[REDACTED:x:{TOKEN}]\n[REDACTED-LITERAL:{TOKEN}]\n"),
        )
        .unwrap();
        assert_eq!(scan_dir(d.path()).unwrap().len(), 2);
    }

    #[test]
    fn real_placeholders_are_exempt() {
        let d = tempfile::tempdir().unwrap();
        let text = "Authorization: [REDACTED:bearer:abcd1234]\n\
                    https://[REDACTED:userinfo:abcd1234]@h/p?ref=[REDACTED:query:00ff00ff]\n\
                    [REDACTED:apikey:abcd1234] [REDACTED:jwt:abcd1234]\n";
        std::fs::write(d.path().join("pty-s1.log"), text).unwrap();
        assert_eq!(scan_dir(d.path()).unwrap(), vec![]);
    }

    #[test]
    fn token_right_after_a_placeholder_is_reported() {
        let d = tempfile::tempdir().unwrap();
        std::fs::write(
            d.path().join("pty-s1.log"),
            format!("[REDACTED:secret:abcd1234]{TOKEN}\n"),
        )
        .unwrap();
        assert_eq!(
            scan_dir(d.path()).unwrap(),
            vec![hit("pty-s1.log", 1, RedactKind::ApiKey)]
        );
    }

    #[test]
    fn two_tokens_on_one_line_are_two_hits() {
        let d = tempfile::tempdir().unwrap();
        std::fs::write(
            d.path().join("pty-s1.log"),
            format!("{TOKEN} and {TOKEN}\n"),
        )
        .unwrap();
        assert_eq!(scan_dir(d.path()).unwrap().len(), 2);
    }

    #[test]
    fn critical_findings_and_rotated_files_are_scanned() {
        let d = tempfile::tempdir().unwrap();
        let rotated = "activity.00000000000000000001.jsonl";
        for f in [
            "critical.jsonl",
            "findings.jsonl",
            "activity.jsonl",
            rotated,
        ] {
            std::fs::write(d.path().join(f), format!("{{\"a\":\"{TOKEN}\"}}\n")).unwrap();
        }
        // Not scanned.
        for f in ["head.json", "critical.through", ".lock", "notes.txt"] {
            std::fs::write(d.path().join(f), TOKEN).unwrap();
        }
        let mut files: Vec<String> = scan_dir(d.path())
            .unwrap()
            .into_iter()
            .map(|h| h.file)
            .collect();
        files.sort();
        assert_eq!(
            files,
            vec![
                "activity.00000000000000000001.jsonl",
                "activity.jsonl",
                "critical.jsonl",
                "findings.jsonl"
            ]
        );
    }

    #[test]
    fn invalid_utf8_is_scanned_lossily() {
        let d = tempfile::tempdir().unwrap();
        let mut bytes = vec![0xff, 0xfe, b' '];
        bytes.extend_from_slice(TOKEN.as_bytes());
        bytes.push(b'\n');
        std::fs::write(d.path().join("pty-s1.log"), bytes).unwrap();
        assert_eq!(scan_dir(d.path()).unwrap().len(), 1);
    }

    #[test]
    fn huge_line_is_scanned() {
        let d = tempfile::tempdir().unwrap();
        let mut line = "a ".repeat(5_000_000);
        line.push_str(TOKEN);
        line.push('\n');
        std::fs::write(d.path().join("pty-s1.log"), line).unwrap();
        assert_eq!(
            scan_dir(d.path()).unwrap(),
            vec![hit("pty-s1.log", 1, RedactKind::ApiKey)]
        );
    }

    #[test]
    fn find_formats_maps_ranges_back_past_literal_placeholders() {
        let text = format!("[REDACTED:x:1] [REDACTED:y:2] {TOKEN}");
        let found = Redactor::find_formats(&text);
        assert_eq!(found.len(), 1);
        assert_eq!(&text[found[0].1.clone()], TOKEN);
        assert!(Redactor::find_formats("plain text").is_empty());
    }

    #[test]
    fn redacted_jsonl_has_no_false_positives() {
        let d = tempfile::tempdir().unwrap();
        write_events(
            d.path(),
            &[
                (
                    "a",
                    serde_json::json!("Cookie: session=abcdef123456; other=zzzzzzzz"),
                ),
                (
                    "b",
                    serde_json::json!(
                        "Authorization: Digest username=\"bob\", response=\"0123456789abcdef\""
                    ),
                ),
                (
                    "c",
                    serde_json::json!("Authorization: Bearer \"tok0123456789abcdef\""),
                ),
                (
                    "d",
                    serde_json::json!("Authorization: Bearer tok0123456789abcdef\nnext line"),
                ),
                (
                    "e",
                    serde_json::json!("curl https://h/p?access_token=opaquevalue123&x=1"),
                ),
            ],
        );
        assert_eq!(scan_dir(d.path()).unwrap(), vec![]);
    }

    #[test]
    fn planted_secret_in_a_json_string_is_reported() {
        let d = tempfile::tempdir().unwrap();
        let line = format!("{{\"v\":1,\"x\":\"a\\nCookie: s={TOKEN}\"}}\n");
        std::fs::write(d.path().join("activity.jsonl"), format!("{{}}\n{line}")).unwrap();
        let hits = scan_dir(d.path()).unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!((hits[0].file.as_str(), hits[0].line), ("activity.jsonl", 2));
        // Keys are scanned too; an unparseable line falls back to the raw text.
        std::fs::write(
            d.path().join("critical.jsonl"),
            format!("{{\"{TOKEN}\":1}}\nnot json {TOKEN}\n"),
        )
        .unwrap();
        let crit: Vec<_> = scan_dir(d.path())
            .unwrap()
            .into_iter()
            .filter(|h| h.file == "critical.jsonl")
            .map(|h| h.line)
            .collect();
        assert_eq!(crit, vec![1, 2]);
    }

    #[test]
    fn query_values_are_checked_against_the_placeholder_form() {
        let d = tempfile::tempdir().unwrap();
        let f = d.path().join("pty-s1.log");
        std::fs::write(&f, "https://h/p?ref=[REDACTED:query:abcd1234]\n").unwrap();
        assert_eq!(scan_dir(d.path()).unwrap(), vec![]);
        std::fs::write(&f, "https://h/p?access_token=opaquevalue123\n").unwrap();
        assert_eq!(
            scan_dir(d.path()).unwrap(),
            vec![hit("pty-s1.log", 1, RedactKind::Query)]
        );
        std::fs::write(&f, "https://h/p?ref=[REDACTED:query:abcd1234]xyz\n").unwrap();
        assert_eq!(scan_dir(d.path()).unwrap().len(), 1);
    }
}
