//! Known-secret set: every secret is matched in all common wire encodings and
//! redacted to the placeholder of the plain value.

use super::{SecretAdded, MIN_SECRET_LEN};
use aho_corasick::{AhoCorasick, MatchKind};
use base64::engine::general_purpose::{STANDARD, STANDARD_NO_PAD, URL_SAFE, URL_SAFE_NO_PAD};
use base64::Engine;
use percent_encoding::{utf8_percent_encode, AsciiSet, NON_ALPHANUMERIC};
use std::collections::HashSet;

/// RFC 3986 unreserved characters stay literal; everything else is `%XX`.
const PCT: &AsciiSet = &NON_ALPHANUMERIC
    .remove(b'-')
    .remove(b'_')
    .remove(b'.')
    .remove(b'~');
/// JS `encodeURIComponent` also leaves `!'()*` raw.
const PCT_JS: &AsciiSet = &PCT
    .remove(b'!')
    .remove(b'\'')
    .remove(b'(')
    .remove(b')')
    .remove(b'*');
/// Python `urllib.parse.quote` default leaves `/` raw.
const PCT_SLASH: &AsciiSet = &PCT.remove(b'/');
const PCT_JS_SLASH: &AsciiSet = &PCT_JS.remove(b'/');

struct Secret {
    value: String,
    tag: String,
    env: bool,
}

#[derive(Default)]
pub(super) struct KnownSet {
    secrets: Vec<Secret>,
    /// Case-sensitive automaton and its pattern -> secret index map.
    exact: Option<(AhoCorasick, Vec<usize>)>,
    /// Case-insensitive automaton (percent-encoded forms: hex digits vary in case).
    folded: Option<(AhoCorasick, Vec<usize>)>,
    /// The same two automata over the normalised forms (see [`normalize`]),
    /// matched against the streaming redactor's normalised projection.
    norm_exact: Option<(AhoCorasick, Vec<usize>)>,
    norm_folded: Option<(AhoCorasick, Vec<usize>)>,
    longest: usize,
}

/// What the normalised projection does with one character.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Step {
    Keep,
    Drop,
    /// Backspace: remove the previous kept character (it is drawn over).
    Erase,
}

/// DEL and zero-width characters: nothing is drawn for them.
fn is_invisible(c: char) -> bool {
    matches!(
        c,
        '\u{7f}' | '\u{200B}'..='\u{200D}' | '\u{2060}' | '\u{FEFF}'
    )
}

/// The normalised projection (R2, extended): whitespace, box drawing
/// (U+2500-U+257F), C0 control bytes, DEL and zero-width characters
/// (U+200B-U+200D, U+2060, U+FEFF) are dropped. With `overstrike`, a
/// backspace instead erases the previous kept character (it is drawn over),
/// but never across whitespace or box drawing, so never across a line end
/// where the stream may be cut. Known secrets are normalised without
/// `overstrike` (a backspace in a secret is just dropped).
#[derive(Default)]
pub(super) struct Projector {
    overstrike: bool,
    /// Kept characters since the last whitespace / box drawing.
    run: usize,
}

impl Projector {
    pub(super) fn new(overstrike: bool) -> Self {
        Self { overstrike, run: 0 }
    }

    pub(super) fn step(&mut self, c: char) -> Step {
        if c.is_whitespace() || ('\u{2500}'..='\u{257F}').contains(&c) {
            self.run = 0;
            return Step::Drop;
        }
        if c == '\u{8}' && self.overstrike && self.run > 0 {
            self.run -= 1;
            return Step::Erase;
        }
        if (c as u32) < 0x20 || is_invisible(c) {
            return Step::Drop;
        }
        self.run += 1;
        Step::Keep
    }
}

/// The normalised form of a secret, made the same way as the projection of
/// terminal text: `\r\n` -> `\n`, then [`Projector`].
pub(super) fn normalize(s: &str) -> String {
    let mut p = Projector::default();
    let mut out = String::new();
    for c in s.replace("\r\n", "\n").chars() {
        match p.step(c) {
            Step::Keep => out.push(c),
            Step::Drop => {}
            Step::Erase => {
                out.pop();
            }
        }
    }
    out
}

/// Normalised forms of `patterns`, deduplicated. Forms shorter than
/// `MIN_SECRET_LEN` are dropped: once whitespace is gone they would match
/// across ordinary words.
fn normalized(patterns: &[(String, usize)]) -> Vec<(String, usize)> {
    let mut seen = HashSet::new();
    patterns
        .iter()
        .map(|(p, i)| (normalize(p), *i))
        .filter(|(p, _)| p.len() >= MIN_SECRET_LEN && seen.insert(p.clone()))
        .collect()
}

/// The "stable inner form" of `base64(prefix ++ secret)` for prefixes of 0, 1 and 2
/// bytes, in both alphabets, unpadded, with the leading and trailing base64
/// characters that mix in neighbouring bytes removed. Secrets are at least
/// `MIN_SECRET_LEN` bytes, so every alignment yields a usable form.
pub fn b64_inner_forms(secret: &[u8]) -> Vec<String> {
    let alignments: &[usize] = &[0, 1, 2];
    let mut out = Vec::new();
    for &k in alignments {
        let mut buf = vec![0u8; k];
        buf.extend_from_slice(secret);
        let start = (8 * k).div_ceil(6);
        let end = (8 * buf.len()) / 6;
        if end <= start {
            continue;
        }
        for engine in [&STANDARD_NO_PAD, &URL_SAFE_NO_PAD] {
            let enc = engine.encode(&buf);
            out.push(enc[start..end].to_string());
        }
    }
    out
}

fn push_unique(list: &mut Vec<String>, seen: &mut HashSet<String>, p: String) {
    if !p.is_empty() && seen.insert(p.clone()) {
        list.push(p);
    }
}

impl KnownSet {
    pub(super) fn add(&mut self, value: &str, tag: String, env: bool) -> SecretAdded {
        if let Some(existing) = self.secrets.iter_mut().find(|s| s.value == value) {
            existing.env |= env;
            return SecretAdded::Duplicate;
        }
        self.secrets.push(Secret {
            value: value.to_string(),
            tag,
            env,
        });
        self.rebuild();
        SecretAdded::Added
    }

    pub(super) fn longest(&self) -> usize {
        self.longest
    }

    fn rebuild(&mut self) {
        let mut seen: HashSet<String> = HashSet::new();
        let mut exact_p: Vec<(String, usize)> = Vec::new();
        let mut fold_p: Vec<(String, usize)> = Vec::new();
        let mut seen_fold: HashSet<String> = HashSet::new();
        for (i, s) in self.secrets.iter().enumerate() {
            let v = s.value.as_bytes();
            let mut exact: Vec<String> = Vec::new();
            let mut fold: Vec<String> = Vec::new();
            push_unique(&mut exact, &mut seen, s.value.clone());
            for form in b64_inner_forms(v) {
                push_unique(&mut exact, &mut seen, form);
            }
            // Whole-value base64, so padding / trailing chars go with the match.
            for e in [
                STANDARD.encode(v),
                STANDARD_NO_PAD.encode(v),
                URL_SAFE.encode(v),
                URL_SAFE_NO_PAD.encode(v),
            ] {
                push_unique(&mut exact, &mut seen, e);
            }
            push_unique(&mut exact, &mut seen, hex::encode(v));
            push_unique(&mut exact, &mut seen, hex::encode_upper(v));
            if let Ok(json) = serde_json::to_string(&s.value) {
                push_unique(&mut exact, &mut seen, json[1..json.len() - 1].to_string());
            }
            for set in [PCT, PCT_JS, PCT_SLASH, PCT_JS_SLASH] {
                let pct = utf8_percent_encode(&s.value, set).to_string();
                if pct == s.value {
                    continue;
                }
                let plus = pct.replace("%20", "+");
                for p in [pct, plus] {
                    let lower = p.to_ascii_lowercase();
                    if seen_fold.insert(lower.clone()) {
                        fold.push(lower);
                    }
                }
            }
            exact_p.extend(exact.into_iter().map(|p| (p, i)));
            fold_p.extend(fold.into_iter().map(|p| (p, i)));
        }
        self.longest = exact_p
            .iter()
            .chain(fold_p.iter())
            .map(|(p, _)| p.len())
            .max()
            .unwrap_or(0);
        self.norm_exact = build(&normalized(&exact_p), false);
        self.norm_folded = build(&normalized(&fold_p), true);
        self.exact = build(&exact_p, false);
        self.folded = build(&fold_p, true);
    }

    /// Merged intervals of every known-secret occurrence, with the tag of the
    /// secret that names each interval. `skip_env` ignores secrets that came
    /// from `add_env` (the path rule: a path is the signal detection needs).
    pub(super) fn hits(&self, input: &str, skip_env: bool) -> Vec<(usize, usize, &str)> {
        self.hits_with([&self.exact, &self.folded], input, skip_env)
    }

    /// Like [`KnownSet::hits`], over a normalised projection with the
    /// normalised forms of every pattern.
    pub(super) fn norm_hits(&self, projected: &str) -> Vec<(usize, usize, &str)> {
        self.hits_with([&self.norm_exact, &self.norm_folded], projected, false)
    }

    fn hits_with(
        &self,
        automata: [&Option<(AhoCorasick, Vec<usize>)>; 2],
        input: &str,
        skip_env: bool,
    ) -> Vec<(usize, usize, &str)> {
        // (start, end, secret index): every occurrence, overlapping ones included.
        let mut hits: Vec<(usize, usize, usize)> = Vec::new();
        for (ac, map) in automata.into_iter().flatten() {
            for m in ac.find_overlapping_iter(input) {
                let idx = map[m.pattern().as_usize()];
                if skip_env && self.secrets[idx].env {
                    continue;
                }
                hits.push((m.start(), m.end(), idx));
            }
        }
        // Earliest start first; at the same start the longest wins.
        hits.sort_by(|a, b| a.0.cmp(&b.0).then(b.1.cmp(&a.1)));
        // Merge overlapping or adjacent hits; the first hit in a group names the tag.
        let mut merged: Vec<(usize, usize, usize)> = Vec::new();
        for (start, end, idx) in hits {
            match merged.last_mut() {
                Some(last) if start <= last.1 => last.1 = last.1.max(end),
                _ => merged.push((start, end, idx)),
            }
        }
        merged
            .into_iter()
            .map(|(s, e, i)| (s, e, self.secrets[i].tag.as_str()))
            .collect()
    }
}

fn build(patterns: &[(String, usize)], fold: bool) -> Option<(AhoCorasick, Vec<usize>)> {
    if patterns.is_empty() {
        return None;
    }
    let ac = AhoCorasick::builder()
        .match_kind(MatchKind::Standard)
        .ascii_case_insensitive(fold)
        .build(patterns.iter().map(|(p, _)| p.as_bytes()))
        .expect("aho-corasick build over finite patterns");
    Some((ac, patterns.iter().map(|(_, i)| *i).collect()))
}
