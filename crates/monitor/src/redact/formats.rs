//! Token formats, headers, and URL credential / query scrubbing.
//!
//! Every function pushes [`Hit`]s over the same input; `redact_str` merges them.

use super::{Hit, RedactKind, Redactor};
use regex::Captures;

/// Provider API-key shapes (whole match replaced).
const API_KEYS: &str = concat!(
    r"sk-ant-[A-Za-z0-9_-]{20,}",
    r"|sk-(?:proj-)?[A-Za-z0-9_-]{20,}",
    r"|gh[pousr]_[A-Za-z0-9]{30,}",
    r"|github_pat_[A-Za-z0-9_]{30,}",
    r"|glpat-[A-Za-z0-9_-]{20,}",
    r"|AKIA[0-9A-Z]{16}",
    r"|AIza[0-9A-Za-z_-]{35}",
    r"|xox[abprs]-[A-Za-z0-9-]{10,}",
    r"|(?:sk|rk|pk)_(?:live|test)_[A-Za-z0-9]{16,}",
    r"|npm_[A-Za-z0-9]{36}",
    r"|hf_[A-Za-z0-9]{30,}",
);

/// A private-key block: through its END line, or to the end of input if absent.
pub(super) const PEM: &str = r"(?s)-----BEGIN [A-Z ]*PRIVATE KEY(?: BLOCK)?-----.*?(?:-----END [A-Z ]*PRIVATE KEY(?: BLOCK)?-----|\z)";
/// A PEM match that ends with its END line (not cut off by the end of input).
pub(super) const PEM_END: &str = r"-----END [A-Z ]*PRIVATE KEY(?: BLOCK)?-----\z";

pub(super) fn scan(r: &Redactor, input: &str, hits: &mut Vec<Hit>) {
    let whole = |kind, re: &regex::Regex, hits: &mut Vec<Hit>| {
        for m in re.find_iter(input) {
            hits.push(r.hit(kind, input, m.start(), m.end()));
        }
    };
    let group = |kind, re: &regex::Regex, hits: &mut Vec<Hit>| {
        for c in re.captures_iter(input) {
            push_group(r, kind, input, &c, hits);
        }
    };

    whole(RedactKind::ApiKey, re!(API_KEYS), hits);
    whole(
        RedactKind::Jwt,
        re!(r"eyJ[A-Za-z0-9_-]{8,}\.eyJ[A-Za-z0-9_-]{8,}\.[A-Za-z0-9_-]{8,}"),
        hits,
    );
    // A PEM block runs through its END line, or to the end of input if absent.
    whole(RedactKind::Pem, re!(PEM), hits);
    group(
        RedactKind::Bearer,
        re!(r#"(?i)\bAuthorization:\s*(?:Bearer|Basic|Token)\s+([^\s"']+)"#),
        hits,
    );
    // Any other scheme (Digest, AWS4-HMAC-SHA256, ...) or none: everything after
    // the scheme word (or after the colon) to end of line. Bearer/Basic/Token
    // are handled by the narrower rule above.
    for c in re!(r"(?i)\bAuthorization:[ \t]*([^\r\n]+)").captures_iter(input) {
        let Some(rest) = c.get(1) else { continue };
        let text = rest.as_str();
        let word_len = text
            .find(|ch: char| !(ch.is_ascii_alphanumeric() || matches!(ch, '.' | '_' | '-')))
            .unwrap_or(text.len());
        let (word, after) = text.split_at(word_len);
        let cred_start = if word.starts_with(|ch: char| ch.is_ascii_alphabetic())
            && after.starts_with([' ', '\t'])
        {
            // The narrow rule above owns an unquoted Bearer/Basic/Token credential;
            // a quoted one falls through to this rule (to end of line).
            let quoted = after
                .trim_start_matches([' ', '\t'])
                .starts_with(['"', '\'']);
            if !quoted && ["bearer", "basic", "token"].contains(&word.to_ascii_lowercase().as_str())
            {
                continue;
            }
            rest.start() + word_len + (after.len() - after.trim_start_matches([' ', '\t']).len())
        } else {
            rest.start()
        };
        if cred_start < rest.end() {
            let ctx = c.get(0).map_or(cred_start, |m| m.start());
            hits.push(
                r.hit(RedactKind::Bearer, input, cred_start, rest.end())
                    .with_ctx(ctx),
            );
        }
    }
    group(
        RedactKind::Bearer,
        re!(r"(?i)\bBearer\s+([A-Za-z0-9._~+/=-]{16,})"),
        hits,
    );
    group(
        RedactKind::Cookie,
        re!(r"(?i)\b(?:Set-)?Cookie:[ \t]*([^\r\n]+)"),
        hits,
    );
    group(
        RedactKind::Userinfo,
        re!(r"(?i)\b[a-z][a-z0-9+.-]*://([^\s/?#]+)@"),
        hits,
    );
    // Webhook URLs carry the credential in the path.
    group(
        RedactKind::ApiKey,
        re!(r"(?i)hooks\.slack\.com/services/([A-Za-z0-9/_-]+)"),
        hits,
    );
    group(
        RedactKind::ApiKey,
        re!(r"(?i)api\.telegram\.org/bot([A-Za-z0-9:_-]{10,})"),
        hits,
    );
    // No leading `\b`: a colour code or a word glued to the scheme
    // (`\x1b[36mhttps://`, `x9https://`) must not hide the query.
    for m in re!(r#"(?i)https?://[^\s"'<>]+"#).find_iter(input) {
        scan_url(r, input, m.start(), m.end(), hits);
    }
}

fn push_group(r: &Redactor, kind: RedactKind, input: &str, c: &Captures<'_>, hits: &mut Vec<Hit>) {
    if let Some(g) = c.get(1).filter(|g| !g.is_empty()) {
        let ctx = c.get(0).map_or(g.start(), |m| m.start());
        hits.push(r.hit(kind, input, g.start(), g.end()).with_ctx(ctx));
    }
}

/// Replaces the value of every `name=value` parameter in `input[start..end]`
/// (names are kept). `&` separates parameters. `ctx` is the URL's start.
fn scan_params(
    r: &Redactor,
    input: &str,
    (start, end): (usize, usize),
    ctx: usize,
    hits: &mut Vec<Hit>,
) {
    let mut pos = start;
    for seg in input[start..end].split('&') {
        if let Some(eq) = seg.find('=') {
            let (vs, ve) = (pos + eq + 1, pos + seg.len());
            if vs < ve {
                hits.push(r.hit(RedactKind::Query, input, vs, ve).with_ctx(ctx));
            }
        }
        pos += seg.len() + 1;
    }
}

/// Query and fragment scrubbing for one `http(s)://` URL at `input[start..end]`.
pub(super) fn scan_url(r: &Redactor, input: &str, start: usize, end: usize, hits: &mut Vec<Hit>) {
    let url = &input[start..end];
    let hash = url.find('#');
    let query_end = hash.unwrap_or(url.len());
    if let Some(q) = url[..query_end].find('?') {
        let (qs, qe) = (start + q + 1, start + query_end);
        let query = &input[qs..qe];
        if !query.contains('=') {
            // An opaque query (`?<token>`) is replaced whole when long enough.
            if query.len() >= 16 {
                hits.push(r.hit(RedactKind::Query, input, qs, qe).with_ctx(start));
            }
        } else {
            scan_params(r, input, (qs, qe), start, hits);
        }
    }
    if let Some(h) = hash {
        scan_params(r, input, (start + h + 1, end), start, hits);
    }
}

#[cfg(test)]
mod tests {
    use crate::redact::{PatternError, PatternScope, RedactKind, Redactor};
    use crate::validate_spec_pattern;

    fn r() -> Redactor {
        Redactor::new([7u8; 32])
    }
    fn assert_gone(out: &str, needle: &str) {
        assert!(!out.contains(needle), "leaked {needle:?} in {out:?}");
    }

    #[test]
    fn provider_keys() {
        for k in [
            "sk-ant-api03-AAAAAAAAAAAAAAAAAAAAAAAA",
            "ghp_0123456789abcdefghijABCDEFGHIJ0123",
            "AKIAIOSFODNN7EXAMPLE",
            "xoxb-1234567890-abcdefghij",
            "sk_live_0123456789abcdef",
        ] {
            let out = r().redact_str(&format!("x {k} y"));
            assert_gone(&out, k);
            assert!(out.starts_with("x [REDACTED:apikey:") && out.ends_with("] y"));
        }
    }

    #[test]
    fn every_provider_format_matches() {
        for k in [
            "sk-proj-AAAAAAAAAAAAAAAAAAAAAAAA",
            "sk-AAAAAAAAAAAAAAAAAAAAAAAA",
            "gho_0123456789abcdefghijABCDEFGHIJ0123",
            "github_pat_0123456789abcdefghijABCDEFGHIJ0123",
            "glpat-AAAAAAAAAAAAAAAAAAAA",
            "AIzaSyA0123456789abcdefghijklmnopqrstuv",
            "rk_test_0123456789abcdef",
            "pk_live_0123456789abcdef",
            "npm_0123456789abcdefghijABCDEFGHIJ012345",
            "hf_0123456789abcdefghijABCDEFGHIJ0123",
        ] {
            let out = r().redact_str(k);
            assert!(
                out.starts_with("[REDACTED:apikey:") && out.ends_with(']'),
                "{k} -> {out}"
            );
        }
    }

    #[test]
    fn tokens_at_edges_and_back_to_back() {
        let a = "AKIAIOSFODNN7EXAMPLE";
        let out = r().redact_str(a);
        assert!(out.starts_with("[REDACTED:apikey:") && out.ends_with(']'));
        let out = r().redact_str(&format!("{a} {a}"));
        assert_eq!(out.matches("[REDACTED:apikey:").count(), 2);
        let out = r().redact_str(&format!("{a},ghp_0123456789abcdefghijABCDEFGHIJ0123"));
        assert_eq!(out.matches("[REDACTED:apikey:").count(), 2);
        assert_gone(&out, "AKIA");
        assert_gone(&out, "ghp_");
    }

    #[test]
    fn jwt_and_bearer() {
        let jwt = "eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxMjM0NTY3ODkwIn0.dBjftJeZ4CVPmB92K27uhbUJU1p1r_wW1gFWFOEjXk";
        assert_gone(&r().redact_str(jwt), "eyJzdWIi");
        let out = r().redact_str("Authorization: Bearer abcdefghijklmnopqrstuvwxyz012345");
        assert!(out.starts_with("Authorization: Bearer [REDACTED:bearer:"));
    }

    #[test]
    fn bearer_variants() {
        let out = r().redact_str("authorization: basic dXNlcjpwYXNzd29yZA==");
        assert!(
            out.starts_with("authorization: basic [REDACTED:bearer:"),
            "{out}"
        );
        let out = r().redact_str("curl -H 'Authorization: Token abc123' x");
        assert_gone(&out, "abc123");
        let out = r().redact_str("got Bearer abcdefghijklmnop.qrstuv ok");
        assert!(out.starts_with("got Bearer [REDACTED:bearer:"), "{out}");
        // Short standalone "Bearer word" is prose, not a credential.
        assert_eq!(r().redact_str("Bearer of bad news"), "Bearer of bad news");
    }

    #[test]
    fn authorization_any_scheme_to_end_of_line() {
        let out =
            r().redact_str("Authorization: Digest username=\"bob\", response=\"abcdef0123\"\nnext");
        assert!(
            out.starts_with("Authorization: Digest [REDACTED:bearer:"),
            "{out}"
        );
        assert!(out.ends_with("]\nnext"), "{out}");
        assert_gone(&out, "abcdef0123");
        let out = r().redact_str(
            "authorization: AWS4-HMAC-SHA256 Credential=AKIDx/2024, Signature=deadbeef99",
        );
        assert!(
            out.starts_with("authorization: AWS4-HMAC-SHA256 [REDACTED:bearer:"),
            "{out}"
        );
        assert_gone(&out, "deadbeef99");
        // Bearer keeps its narrower behaviour: only the token is replaced and tagged.
        let out = r().redact_str("Authorization: Bearer abcdefghijklmnopqrstuvwxyz012345 tail");
        let ph = r().placeholder(RedactKind::Bearer, b"abcdefghijklmnopqrstuvwxyz012345");
        assert_eq!(out, format!("Authorization: Bearer {ph} tail"));
    }

    #[test]
    fn quoted_bearer_credentials() {
        for (input, cred) in [
            (r#"Authorization: Bearer "tok12345678""#, "tok12345678"),
            ("Authorization: Bearer 'tok12345678'", "tok12345678"),
            (r#"Authorization: Bearer "tok 12345678""#, "12345678"),
        ] {
            let out = r().redact_str(input);
            assert_gone(&out, cred);
            assert!(out.starts_with("Authorization: Bearer "), "{out}");
        }
    }

    #[test]
    fn authorization_without_scheme_word() {
        let out = r().redact_str("Authorization: lin_api_abc123def456");
        let ph = r().placeholder(RedactKind::Bearer, b"lin_api_abc123def456");
        assert_eq!(out, format!("Authorization: {ph}"));
        let out = r().redact_str("authorization: 0123456789abcdef\nnext");
        let ph = r().placeholder(RedactKind::Bearer, b"0123456789abcdef");
        assert_eq!(out, format!("authorization: {ph}\nnext"));
    }

    #[test]
    fn cookie_header_to_end_of_line() {
        let out = r().redact_str("Set-Cookie: sid=abc; Path=/\nnext line");
        assert!(out.starts_with("Set-Cookie: [REDACTED:cookie:"), "{out}");
        assert!(out.ends_with("]\nnext line"), "{out}");
        assert_gone(&out, "sid=abc");
    }

    #[test]
    fn pem_block_multiline_and_unterminated() {
        let pem = "-----BEGIN OPENSSH PRIVATE KEY-----\nb3BlbnNzaC1rZXktdjE\nAAAA\n-----END OPENSSH PRIVATE KEY-----";
        let out = r().redact_str(&format!("before\n{pem}\nafter"));
        assert_gone(&out, "b3BlbnNz");
        assert!(out.starts_with("before\n[REDACTED:pem:") && out.ends_with("]\nafter"));
        assert_gone(
            &r().redact_str("-----BEGIN RSA PRIVATE KEY-----\nMIIEow"),
            "MIIEow",
        );
        assert_gone(
            &r().redact_str("-----BEGIN PRIVATE KEY-----\nMIIEow\n-----END PRIVATE KEY-----"),
            "MIIEow",
        );
    }

    #[test]
    fn url_userinfo_and_all_query_values() {
        let out = r().redact_str(
            "git clone https://bob:hunter2pw@example.com/r.git?ref=main&token=abc#access_token=zzz",
        );
        assert_gone(&out, "hunter2pw");
        assert_gone(&out, "=main");
        assert_gone(&out, "=abc");
        assert_gone(&out, "=zzz");
        assert!(out.contains("example.com/r.git?ref=[REDACTED:query:"));
        assert!(out.contains("&token=[REDACTED:query:"));
    }

    #[test]
    fn url_edge_shapes() {
        // No path, uppercase scheme, userinfo only.
        let out = r().redact_str("HTTPS://bob:pw12345x@host.test?a=secretvalue");
        assert_gone(&out, "pw12345x");
        assert_gone(&out, "secretvalue");
        assert!(out.contains("host.test?a=[REDACTED:query:"), "{out}");
        // A URL with no query is untouched.
        assert_eq!(
            r().redact_str("see https://example.com/"),
            "see https://example.com/"
        );
        // Fragment without `=` is left alone.
        assert_eq!(
            r().redact_str("https://example.com/doc#section"),
            "https://example.com/doc#section"
        );
        // Query at the very end of the string.
        let out = r().redact_str("https://h.test/?k=v1234");
        let ph = r().placeholder(RedactKind::Query, b"v1234");
        assert_eq!(out, format!("https://h.test/?k={ph}"));
    }

    #[test]
    fn plain_text_and_hashes_survive() {
        let s =
            "commit 9fbc8426a1b2c3d4e5f60718293a4b5c6d7e8f90 in /home/developer/app/src/main.rs";
        assert_eq!(r().redact_str(s), s);
    }

    #[test]
    fn extra_patterns_and_no_double_redaction() {
        let r = r();
        r.set_extra_patterns(PatternScope::Host, &["ACME-[0-9]{6}".into()])
            .unwrap();
        assert!(matches!(
            r.set_extra_patterns(PatternScope::Host, &["(unclosed".into()]),
            Err(PatternError::Invalid { index: 0, .. })
        ));
        let once = r.redact_str("id ACME-123456 key sk-ant-api03-AAAAAAAAAAAAAAAAAAAAAAAA");
        assert!(once.contains("[REDACTED:pattern:") && once.contains("[REDACTED:apikey:"));
        // The failed call kept the previous patterns.
        assert!(r
            .redact_str("ACME-999999")
            .starts_with("[REDACTED:pattern:"));
    }

    #[test]
    fn fake_placeholder_wrapping_secret_is_redacted() {
        let out = r().redact_str(
            "[REDACTED:secret:deadbeef] [REDACTED:x:sk-ant-api03-AAAAAAAAAAAAAAAAAAAAAAAA]",
        );
        assert_gone(&out, "sk-ant-api03-AAAA");
        assert!(!out.contains("[REDACTED:secret:deadbeef]"));
        assert!(out.starts_with(
            "[REDACTED-LITERAL:secret:deadbeef] [REDACTED-LITERAL:x:[REDACTED:apikey:"
        ));
    }

    #[test]
    fn known_secret_inside_a_format_match_is_one_placeholder() {
        let r = r();
        r.add_secret("AKIAIOSFODNN7EXAMPLE");
        let out = r.redact_str("k=AKIAIOSFODNN7EXAMPLE end");
        assert_eq!(out.matches("[REDACTED:").count(), 1, "{out}");
        assert_gone(&out, "AKIA");
    }

    #[test]
    fn spec_patterns_cannot_blind_the_log() {
        for p in [".+", ".*", "a?", r"\w+", r"\S+", "[a-z]", "/"] {
            assert!(validate_spec_pattern(p).is_err(), "{p} must be rejected");
        }
        assert!(validate_spec_pattern("ACME-[0-9]{6}").is_ok());
        assert!(validate_spec_pattern("(unclosed").is_err());
        let r = r();
        assert!(matches!(
            r.set_extra_patterns(PatternScope::SpecPty, &[".+".into()]),
            Err(PatternError::TooBroad { index: 0 })
        ));
        r.set_extra_patterns(PatternScope::SpecPty, &["ACME-[0-9]{6}".into()])
            .unwrap();
        assert_eq!(r.redact_str("id ACME-123456"), "id ACME-123456"); // SpecPty does not apply to events
        assert_eq!(r.spec_pty_patterns().len(), 1);
    }

    #[test]
    fn quoted_key_value_never_spans_lines() {
        // An unclosed quote on one line must not swallow (or hide) the next.
        let out = r().redact_str("a='\nTOKEN='s3cret part2'\n");
        assert_gone(&out, "s3cret");
        assert_gone(&out, "part2");
        assert!(out.starts_with("a='\nTOKEN=[REDACTED:arg:"), "{out}");
        let out = r().redact_str("PASSWORD= hunter2hunter2\nnext");
        assert_gone(&out, "hunter2");
        assert!(out.ends_with("]\nnext"), "{out}");
    }

    #[test]
    fn url_query_without_a_word_boundary_before_the_scheme() {
        for input in [
            "x9https://h.test/a?code=SECRETVALUE1",
            "\x1b[36mhttps://h.test/a?code=SECRETVALUE1",
        ] {
            let out = r().redact_str(input);
            assert_gone(&out, "SECRETVALUE1");
            assert!(out.contains("?code=[REDACTED:query:"), "{out}");
        }
    }

    #[test]
    fn json_pair_value_ends_at_line_end() {
        // Valid JSON strings cannot hold raw newlines: an unterminated value
        // ends at the line end and is still redacted.
        let out = r().redact_str("{\"password\": \"s3cretHEAD\n}");
        assert_gone(&out, "s3cretHEAD");
        assert!(out.starts_with("{\"password\": \"[REDACTED:arg:"), "{out}");
        assert!(out.ends_with("]\n}"), "{out}");
        let out = r().redact_str("{\"password\": \"s3cretHEAD\r\nnext\"}");
        assert_gone(&out, "s3cretHEAD");
        assert!(out.ends_with("]\r\nnext\"}"), "{out}");
        // A name never spans lines either.
        let out = r().redact_str("say \"hi\nthere\": \"x\"");
        assert_eq!(out, "say \"hi\nthere\": \"x\"");
    }

    #[test]
    fn webhooks_bare_query_and_path_flags() {
        let out =
            r().redact_str("https://hooks.slack.com/services/T0000/B0000/abcdefghijklmnopqrstuvwx");
        assert_gone(&out, "abcdefghijklmnop");
        let out = r().redact_str("GET https://h.test/cb?abcdefghijklmnopqrstuvwxyz012345");
        assert_gone(&out, "abcdefghijklmnop");
        let out = r().redact_str("https://api.telegram.org/bot123456:ABC-defGHIjkl/getMe");
        assert_gone(&out, "ABC-def");
        assert!(out.ends_with("/getMe"), "{out}");
        // A short opaque query is not a credential.
        assert_eq!(r().redact_str("https://h.test/?abc"), "https://h.test/?abc");
    }
}
