//! Streaming redactor for terminal (PTY) output.
//!
//! Raw PTY bytes arrive in arbitrary chunks. [`StreamRedactor::push`] holds
//! back the tail of the stream and releases only a prefix that ends at a
//! *safe release point*: a point no match can cross and no match needs
//! context from across. Cutting at a safe point and redacting both sides gives
//! the same bytes as redacting the whole, so the output does not depend on how
//! the stream was chunked (outside the size-triggered fallbacks below).
//!
//! Per push:
//!
//! 1. **Tokenise** the held bytes: text; CSI (`ESC [` .. final byte) and the
//!    other payload-free escapes (`ESC 7`, `ESC ( B`, a bare `ESC \`), both
//!    invisible; string sequences (OSC, DCS, SOS, PM, APC) ending at `BEL`,
//!    `ESC \` or an `ESC` that starts the next sequence, whose payload is text;
//!    and at most one incomplete trailing sequence. A sequence that would be
//!    longer than [`ESC_CAP`] is not a sequence: its `ESC` becomes text and an
//!    overrun is counted (once per stream offset).
//! 2. **Views** with an offset map back to the held bytes:
//!    - the visible text (every sequence removed) and **each string payload on
//!      its own**, not one concatenated view: a title change inside a secret
//!      or token must not split it, and a URL in an OSC 8 payload must not run
//!      on into the link text;
//!    - two normalised projections of the visible text (R2): whitespace, box
//!      drawing (U+2500-U+257F), C0 control bytes, DEL and zero-width
//!      characters (U+200B-U+200D, U+2060, U+FEFF) dropped; the second (only
//!      when there is a backspace) also applies backspace overstrike, which
//!      never reaches back across whitespace, so never across a line end.
//!      Known secrets are normalised by the same [`Projector`] before
//!      comparing.
//!
//!    An OSC 52 (clipboard) payload is not scanned: its data is replaced by
//!    `[DROPPED:<len>]`. An OSC 52 longer than [`ESC_CAP`] does not become
//!    text: after the overrun its data is dropped byte by byte up to the
//!    terminator, with no bytes held, and emitted as
//!    `ESC ] 52 ; <sel> ; [DROPPED:<total len>]` plus the terminator. A literal `[REDACTED:` is neutralised in the emitted
//!    bytes too, even with a sequence inside it.
//! 3. **Matches**: every layer `redact_str` applies, plus `SpecPty` patterns,
//!    over the visible text and each payload; known secrets again over both
//!    projections. Each match maps back to the smallest covering range of
//!    held bytes.
//! 4. **Release point**: the largest point just after a visible `\n` or `\r`
//!    with at least `H = max(longest_known_len() - 1, MIN_HOLD)` projected
//!    bytes after it (in the shorter projection), not inside a sequence, a
//!    character, an open private-key block or a match **extent**. The extent
//!    of a match starts where the whole regex match starts, so a value keeps
//!    the `NAME=`, `"name":`, `Authorization:` or URL it needs; extents merge
//!    on adjacency, as adjacent hits merge into one placeholder. A blocked
//!    candidate moves below the extent and the line search runs again (rather
//!    than cutting at the hit start, which would strip a value's context).
//! 5. **Bounds**:
//!    - [`STREAM_HOLDBACK_CAP`]: when nothing can be released, or the release
//!      would leave more than `STREAM_HOLDBACK_CAP + H` held, fall back to the
//!      last whitespace, then to the raw tail. A complete match there is
//!      released whole; a still-growing match larger than the cap (an unclosed
//!      `KEY="`, a megabyte "token") is cut through: its head is replaced and
//!      an overrun is counted. Memory stays bounded.
//!    - [`PEM_CAP`]: a private-key block whose END line is not within its first
//!      `PEM_CAP` bytes is closed by force (even when that END is already
//!      held, so every chunking decides alike): its bytes up to the last line
//!      end of that window become one `pem` placeholder, an overrun is
//!      counted, and later lines are ordinary text. Decision and cut depend
//!      only on those `PEM_CAP` bytes.
//!    - A push is processed in 64 KiB pieces; a push without `\n`/`\r` rescans
//!      only after 1024 new bytes. Each scan costs O(held bytes + H); held
//!      bytes are bounded by the caps above plus H. H grows with the longest
//!      known-secret pattern (encodings included), so adding a large known
//!      secret raises both what is held back and the per-push cost.
//! 6. **Fail closed**: if processing panics, the held bytes are dropped (never
//!    emitted raw) and replaced by `[DROPPED:<len>]`; an overrun is counted.
//!
//! # Known limits
//!
//! - Fallback cuts (no whitespace for longer than the cap, cut-through, the
//!   forced PEM cut) depend on buffer size, so are not chunking-invariant; a
//!   secret straddling a forced PEM cut has its tail rescanned as plain text.
//! - Each unclosed `KEY="` can blind up to about `STREAM_HOLDBACK_CAP + H`
//!   bytes (counted as an overrun); `redact_str` ends a quoted value at the
//!   line end.
//! - An unterminated OSC 52 drops all following output until the next `ESC` or
//!   `BEL` (`CAN`/`SUB` do not end it); this counts as one overrun.
//! - Hit adjacency is judged on raw bytes: two hits separated only by a CSI get
//!   two placeholders where `redact_str` on the plain text gives one.
//! - Release is lazy: a push without a line end rescans only every 1024 bytes,
//!   so `take_overruns` may report an `ESC` overrun one push late.
//! - Overstrike by cursor movement (`XX\x1b[2D` then redraw) is not modelled,
//!   only backspace; a secret drawn over its own text that way can escape the
//!   projection (its bytes still match when they are contiguous).
//! - Charset designators (`ESC ( 0` and friends) are invisible: text drawn
//!   in the DEC line-drawing set shows different glyphs than its bytes, so a
//!   secret can be displayed without being in the bytes, or vice versa.
//! - Regex rules that need a closing delimiter and can span lines (an
//!   arbitrary `SpecPty`/`Host` pattern) are only invariant within `H` bytes.

use super::known::{Projector, Step};
use super::{
    formats, install_panic_hook, merge_hits, secret_hit, Hit, InRedaction, RedactKind, RedactOpts,
    Redacted, Redactor, LITERAL_FROM,
};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::Arc;

/// Raw bytes held when no boundary is found.
pub const STREAM_HOLDBACK_CAP: usize = 8192;
/// Longest control sequence treated as one.
pub const ESC_CAP: usize = 4096;
/// Longest private-key block suppressed without an `END` line.
pub const PEM_CAP: usize = 16_384;
/// Minimum number of projected bytes held back.
pub const MIN_HOLD: usize = 256;

/// A push is processed in pieces of at most this size, so memory stays bounded
/// whatever the caller passes (the output does not depend on chunking).
const PIECE: usize = 65_536;
/// A push without `\n`/`\r` rescans only after this many new bytes.
const RESCAN_STEP: usize = 1024;
/// Inserted before the `:` of a literal `[REDACTED:` in the input.
const LITERAL_INSERT: &str = "-LITERAL";
const ESC: u8 = 0x1b;

/// Redacts a PTY byte stream. Create with [`Redactor::stream`].
pub struct StreamRedactor {
    r: Arc<Redactor>,
    pending: Vec<u8>,
    overruns: u32,
    /// Absolute stream offset of `pending[0]`.
    base: u64,
    /// ESC overruns at absolute offsets below this were already counted.
    overrun_mark: u64,
    /// `pending.len()` right after the last scan.
    scanned_len: usize,
    /// Clipboard (OSC 52) data removed from `pending` after an `ESC_CAP`
    /// overrun: (offset in the `base` numbering where `[DROPPED:<len>]` goes,
    /// dropped length). Only the `ESC ] 52 ; <sel> ;` prefix and the
    /// terminator stay in `pending`.
    clips: Vec<(u64, u64)>,
    /// Set while the data of the last clip is still arriving: every byte up to
    /// the terminator is counted and dropped, never held. The flag records an
    /// `ESC` at the end of the previous piece (a possible `ESC \`).
    open_clip: Option<bool>,
}

impl Redactor {
    /// A streaming redactor for terminal output that shares this redactor's
    /// known secrets, patterns and key.
    pub fn stream(self: &Arc<Self>) -> StreamRedactor {
        StreamRedactor {
            r: Arc::clone(self),
            pending: Vec::new(),
            overruns: 0,
            base: 0,
            overrun_mark: 0,
            scanned_len: 0,
            clips: Vec::new(),
            open_clip: None,
        }
    }
}

impl StreamRedactor {
    /// Feed raw PTY output; returns redacted bytes that are safe to persist now.
    pub fn push(&mut self, chunk: &[u8]) -> Redacted<Vec<u8>> {
        let mut out = Vec::new();
        for piece in chunk.chunks(PIECE) {
            let piece = self.swallow(piece);
            self.pending.extend_from_slice(piece);
            let line_end = piece.iter().any(|&c| c == b'\n' || c == b'\r');
            let grown = self.pending.len() >= self.scanned_len + RESCAN_STEP;
            // With at most H bytes held nothing can be released (and no bound
            // can be hit: every cap is larger than H).
            if self.pending.len() <= self.hold() || !(line_end || grown) {
                continue;
            }
            self.guarded(&mut out, false);
            self.scanned_len = self.pending.len();
        }
        Redacted::new(out)
    }

    /// Flush everything still held back (session end).
    pub fn finish(mut self) -> Redacted<Vec<u8>> {
        let mut out = Vec::new();
        self.guarded(&mut out, true);
        Redacted::new(out)
    }

    /// Number of times a bound (PEM_CAP / ESC_CAP) was hit since the last call; resets to 0.
    pub fn take_overruns(&mut self) -> u32 {
        std::mem::take(&mut self.overruns)
    }

    /// `H`: projected bytes always held back.
    fn hold(&self) -> usize {
        self.r.longest_known_len().saturating_sub(1).max(MIN_HOLD)
    }

    /// Runs [`Self::process`]; fail closed if it panics: everything held is
    /// dropped (never emitted raw) and replaced by a `[DROPPED:<len>]` marker.
    fn guarded(&mut self, out: &mut Vec<u8>, finishing: bool) {
        install_panic_hook();
        let before = out.len();
        let done = catch_unwind(AssertUnwindSafe(|| {
            let _quiet = InRedaction::enter();
            self.process(out, finishing);
        }));
        if done.is_err() {
            out.truncate(before);
            let lost = self.pending.len();
            out.extend_from_slice(format!("[DROPPED:{lost}]").as_bytes());
            self.advance(lost);
            self.overruns = self.overruns.saturating_add(1);
        }
    }

    fn advance(&mut self, n: usize) {
        self.pending.drain(..n);
        let end = self.base + n as u64;
        // A clip at exactly `n` was emitted with the bytes before it.
        self.clips.retain(|&(at, _)| at > end);
        self.base = end;
    }

    /// While a clip is open, drops and counts its data from `piece` and
    /// appends its terminator (`BEL` or `ESC \`) to `pending`; returns the
    /// bytes after the clip. An `ESC` that starts something else ends the
    /// clip without a terminator, as it ends any string sequence.
    fn swallow<'a>(&mut self, piece: &'a [u8]) -> &'a [u8] {
        let Some(esc) = self.open_clip else {
            return piece;
        };
        if piece.is_empty() {
            return piece;
        }
        if esc {
            if piece[0] == b'\\' {
                self.pending.extend_from_slice(b"\x1b\\");
                self.open_clip = None;
                return &piece[1..];
            }
            self.pending.push(ESC);
            self.open_clip = None;
            return piece;
        }
        let stop = piece.iter().position(|&c| c == 0x07 || c == ESC);
        let data = stop.unwrap_or(piece.len());
        if let Some(last) = self.clips.last_mut() {
            last.1 += data as u64;
        }
        let Some(j) = stop else {
            return &[];
        };
        if piece[j] == 0x07 {
            self.pending.push(0x07);
            self.open_clip = None;
            return &piece[j + 1..];
        }
        match piece.get(j + 1) {
            None => {
                self.open_clip = Some(true);
                &[]
            }
            Some(b'\\') => {
                self.pending.extend_from_slice(b"\x1b\\");
                self.open_clip = None;
                &piece[j + 2..]
            }
            Some(_) => {
                self.open_clip = None;
                &piece[j..]
            }
        }
    }

    /// An OSC 52 that overran `ESC_CAP` at `s`: keep `ESC ] 52 ; <sel> ;`
    /// (the selection read from the first `ESC_CAP` bytes only) and switch to
    /// dropping its data, so no clipboard byte is held or emitted.
    fn open_clip_at(&mut self, s: usize) {
        let window_end = (s + ESC_CAP).min(self.pending.len());
        let data_start = self.pending[s + 5..window_end]
            .iter()
            .position(|&c| c == b';')
            .map_or(s + 5, |k| s + 5 + k + 1);
        let tail = self.pending.split_off(data_start);
        self.clips.push((self.base + data_start as u64, 0));
        self.open_clip = Some(false);
        let rest = self.swallow(&tail);
        self.pending.extend_from_slice(rest);
    }

    /// Clips inside `pending`, as (pending offset, dropped length).
    fn clip_edits(&self) -> Vec<(usize, u64)> {
        self.clips
            .iter()
            .filter(|&&(at, _)| at >= self.base)
            .map(|&(at, len)| ((at - self.base) as usize, len))
            .collect()
    }

    fn process(&mut self, out: &mut Vec<u8>, finishing: bool) {
        loop {
            let n = self.pending.len();
            let an = analyze(&self.pending, finishing);
            for &s in &an.overruns {
                let abs = self.base + s as u64;
                if abs >= self.overrun_mark {
                    self.overrun_mark = abs + 1;
                    self.overruns = self.overruns.saturating_add(1);
                }
            }
            if let Some(&s) = an
                .overruns
                .iter()
                .find(|&&s| self.pending[s..].starts_with(b"\x1b]52;"))
            {
                self.open_clip_at(s);
                continue;
            }
            let clips = self.clip_edits();
            let mut hits = collect(&self.r, &an);
            let groups = extent_groups(&hits);
            let blocks = pem_blocks(&an);

            // A private-key block without an END line inside its first PEM_CAP
            // bytes is closed by force. The decision and the cut depend only on
            // those bytes, so they are the same however the stream was chunked.
            let forced = blocks
                .iter()
                .find(|(b, end)| n > b + PEM_CAP && end.is_none_or(|e| e > b + PEM_CAP));
            if let Some(&(b, _)) = forced {
                let start = containing(&groups, b).map_or(b, |g| g.0);
                let cut = forced_cut(&self.pending, b);
                emit(&self.pending, start, &merge_hits(hits), &an, &clips, out);
                let ph = self
                    .r
                    .placeholder(RedactKind::Pem, &self.pending[start..cut]);
                out.extend_from_slice(ph.as_bytes());
                self.advance(cut);
                self.overruns = self.overruns.saturating_add(1);
                continue;
            }

            let open = blocks.last().filter(|(_, e)| e.is_none()).map(|&(b, _)| b);
            if finishing {
                // An open block is replaced to the end of the stream.
                if let Some(b) = open {
                    let (ph, kind) = hits
                        .iter()
                        .filter(|h| h.start == b)
                        .max_by_key(|h| h.end)
                        .map(|h| (h.ph.clone(), h.kind))
                        .unwrap_or_else(|| {
                            (
                                self.r.placeholder(RedactKind::Pem, &self.pending[b..]),
                                RedactKind::Pem,
                            )
                        });
                    hits.push(Hit {
                        start: b,
                        end: n,
                        ph,
                        kind,
                        prio: 2,
                        ctx: b,
                    });
                }
                emit(&self.pending, n, &merge_hits(hits), &an, &clips, out);
                self.advance(n);
                return;
            }

            let (p, cut_through) = release_point(&self.pending, &an, &groups, open, self.hold());
            if cut_through {
                self.overruns = self.overruns.saturating_add(1);
            }
            if p > 0 {
                emit(&self.pending, p, &merge_hits(hits), &an, &clips, out);
                self.advance(p);
            }
            return;
        }
    }
}

/// Text decoded lossily, with the raw range of the character behind each byte.
#[derive(Default)]
struct View {
    text: String,
    /// Raw start of the character each text byte belongs to.
    rs: Vec<usize>,
    /// Raw end of the character each text byte belongs to.
    re: Vec<usize>,
}

impl View {
    fn push_char(&mut self, c: char, start: usize, end: usize) {
        let before = self.text.len();
        self.text.push(c);
        let added = self.text.len() - before;
        self.rs.extend(std::iter::repeat_n(start, added));
        self.re.extend(std::iter::repeat_n(end, added));
    }

    /// Removes the last character (a backspace drew over it).
    fn pop_char(&mut self) {
        if let Some(c) = self.text.pop() {
            let keep = self.rs.len() - c.len_utf8();
            self.rs.truncate(keep);
            self.re.truncate(keep);
        }
    }

    /// Appends `buf[start..end]` decoded lossily (one U+FFFD per invalid
    /// sequence); `unit` is called with the raw start of every character.
    fn push_lossy(&mut self, buf: &[u8], start: usize, end: usize, mut unit: impl FnMut(usize)) {
        let mut pos = start;
        for chunk in buf[start..end].utf8_chunks() {
            for (i, c) in chunk.valid().char_indices() {
                unit(pos + i);
                self.push_char(c, pos + i, pos + i + c.len_utf8());
            }
            pos += chunk.valid().len();
            let bad = chunk.invalid().len();
            if bad > 0 {
                unit(pos);
                self.push_char('\u{FFFD}', pos, pos + bad);
                pos += bad;
            }
        }
    }

    /// Raw range covering text bytes `a..b` (`a < b`).
    fn raw(&self, a: usize, b: usize) -> (usize, usize) {
        (self.rs[a], self.re[b - 1])
    }

    fn copy_from(&mut self, other: &View, a: usize, b: usize) {
        self.text.push_str(&other.text[a..b]);
        self.rs.extend_from_slice(&other.rs[a..b]);
        self.re.extend_from_slice(&other.re[a..b]);
    }

    /// Rewrites every literal `[REDACTED:` to `[REDACTED-LITERAL:` (as
    /// `redact_str` does) and records the raw offset of each `:` so the
    /// emitted bytes get the same insertion.
    fn neutralised(self, inserts: &mut Vec<usize>) -> View {
        if !self.text.contains(LITERAL_FROM) {
            return self;
        }
        let mut out = View::default();
        let mut last = 0;
        for (i, _) in self.text.match_indices(LITERAL_FROM) {
            let colon = i + LITERAL_FROM.len() - 1;
            out.copy_from(&self, last, colon);
            let at = self.rs[colon];
            out.text.push_str(LITERAL_INSERT);
            out.rs.extend(std::iter::repeat_n(at, LITERAL_INSERT.len()));
            out.re.extend(std::iter::repeat_n(at, LITERAL_INSERT.len()));
            inserts.push(at);
            last = colon;
        }
        out.copy_from(&self, last, self.text.len());
        out
    }
}

/// Outcome of parsing an escape sequence at an `ESC`.
enum Seq {
    /// Complete; `payload` is the text range of a string sequence.
    Done {
        end: usize,
        payload: Option<(usize, usize)>,
    },
    /// More bytes are needed to decide.
    Incomplete,
    /// Not a sequence: the `ESC` is text.
    Text,
    /// Longer than `ESC_CAP` without a terminator: the `ESC` is text.
    Overrun,
}

fn is_string_intro(c: u8) -> bool {
    matches!(c, b']' | b'P' | b'X' | b'^' | b'_')
}

/// Parses the sequence starting at `buf[s] == ESC`. Every decision depends
/// only on `buf[s..s + ESC_CAP + 1]`.
fn scan_seq(buf: &[u8], s: usize) -> Seq {
    let Some(&intro) = buf.get(s + 1) else {
        return Seq::Incomplete;
    };
    // (allowed middle bytes, allowed final bytes) for CSI and nF escapes.
    let (mid, fin): (std::ops::RangeInclusive<u8>, std::ops::RangeInclusive<u8>) = match intro {
        _ if is_string_intro(intro) => {
            let mut i = s + 2;
            loop {
                if i - s >= ESC_CAP {
                    return Seq::Overrun;
                }
                let Some(&c) = buf.get(i) else {
                    return Seq::Incomplete;
                };
                match c {
                    0x07 => {
                        return Seq::Done {
                            end: i + 1,
                            payload: Some((s + 2, i)),
                        }
                    }
                    ESC => {
                        let Some(&d) = buf.get(i + 1) else {
                            return Seq::Incomplete;
                        };
                        if d != b'\\' {
                            // Another sequence starts: this string ends here.
                            return Seq::Done {
                                end: i,
                                payload: Some((s + 2, i)),
                            };
                        }
                        if i + 2 - s > ESC_CAP {
                            return Seq::Overrun;
                        }
                        return Seq::Done {
                            end: i + 2,
                            payload: Some((s + 2, i)),
                        };
                    }
                    _ => i += 1,
                }
            }
        }
        b'[' => (0x20..=0x3f, 0x40..=0x7e),
        0x20..=0x2f => (0x20..=0x2f, 0x30..=0x7e),
        0x30..=0x7e => {
            return Seq::Done {
                end: s + 2,
                payload: None,
            }
        }
        _ => return Seq::Text,
    };
    let mut i = s + 2;
    loop {
        if i - s >= ESC_CAP {
            return Seq::Overrun;
        }
        let Some(&c) = buf.get(i) else {
            return Seq::Incomplete;
        };
        if fin.contains(&c) && !mid.contains(&c) {
            return Seq::Done {
                end: i + 1,
                payload: None,
            };
        }
        if !mid.contains(&c) {
            return Seq::Text;
        }
        i += 1;
    }
}

/// A complete sequence: `(start, end, payload range of a string sequence)`.
type SeqSpan = (usize, usize, Option<(usize, usize)>);

/// Sequence structure of `buf`.
#[derive(Default)]
struct Tokens {
    /// Text runs `(start, end)`.
    text: Vec<(usize, usize)>,
    /// Complete sequences `(start, end, payload)`.
    seqs: Vec<SeqSpan>,
    /// Start of the incomplete trailing sequence.
    incomplete: Option<usize>,
    /// Offsets of `ESC`s whose sequence overran `ESC_CAP`.
    overruns: Vec<usize>,
}

/// With `finishing`, an incomplete trailing sequence is complete at the end of
/// the input (a string sequence's payload is then still scanned).
fn tokenize(buf: &[u8], finishing: bool) -> Tokens {
    let n = buf.len();
    let mut t = Tokens::default();
    let (mut i, mut text_start) = (0, 0);
    while let Some(off) = buf[i..].iter().position(|&c| c == ESC) {
        let s = i + off;
        match scan_seq(buf, s) {
            Seq::Done { end, payload } => {
                t.text.push((text_start, s));
                t.seqs.push((s, end, payload));
                (i, text_start) = (end, end);
            }
            Seq::Incomplete => {
                t.text.push((text_start, s));
                if finishing {
                    let payload = buf
                        .get(s + 1)
                        .filter(|&&c| is_string_intro(c))
                        .map(|_| (s + 2, n));
                    t.seqs.push((s, n, payload));
                } else {
                    t.incomplete = Some(s);
                }
                (i, text_start) = (n, n);
            }
            Seq::Text => i = s + 1,
            Seq::Overrun => {
                t.overruns.push(s);
                i = s + 1;
            }
        }
        if i >= n {
            break;
        }
    }
    t.text.push((text_start, n));
    t.text.retain(|(a, b)| a < b);
    t
}

/// Everything the release decision needs about the held bytes.
struct Analysis {
    is_text: Vec<bool>,
    /// Cutting at `i` splits neither a sequence nor a character.
    bnd: Vec<bool>,
    /// Visible text (neutralised).
    vis: View,
    /// Normalised projection of the visible text (what the bytes hold).
    proj: View,
    /// The projection with backspace overstrike applied (what the terminal
    /// shows), when the visible text has a backspace.
    over: Option<View>,
    /// Each string payload (neutralised).
    payloads: Vec<View>,
    /// OSC 52 data ranges, replaced by `[DROPPED:<len>]`.
    drops: Vec<(usize, usize)>,
    /// Raw offsets where `-LITERAL` is inserted.
    inserts: Vec<usize>,
    incomplete: Option<usize>,
    overruns: Vec<usize>,
}

fn analyze(buf: &[u8], finishing: bool) -> Analysis {
    let n = buf.len();
    let tokens = tokenize(buf, finishing);
    let mut is_text = vec![false; n];
    let mut bnd = vec![false; n + 1];
    bnd[0] = true;
    let mut vis = View::default();
    for &(a, b) in &tokens.text {
        is_text[a..b].iter_mut().for_each(|x| *x = true);
        vis.push_lossy(buf, a, b, |i| bnd[i] = true);
        bnd[b] = true;
    }
    let mut inserts = Vec::new();
    let mut payloads = Vec::new();
    let mut drops = Vec::new();
    for &(s, e, payload) in &tokens.seqs {
        bnd[s] = true;
        bnd[e] = true;
        let Some((ps, pe)) = payload else { continue };
        let mut text_end = pe;
        if buf[s + 1] == b']' && buf[ps..pe].starts_with(b"52;") {
            // Clipboard: keep `52;<selection>;`, drop the data unscanned.
            text_end = buf[ps + 3..pe]
                .iter()
                .position(|&c| c == b';')
                .map_or(ps + 3, |k| ps + 3 + k + 1);
            if text_end < pe {
                drops.push((text_end, pe));
            }
        }
        let mut v = View::default();
        v.push_lossy(buf, ps, text_end, |_| {});
        payloads.push(v.neutralised(&mut inserts));
    }
    if let Some(s) = tokens.incomplete {
        bnd[s] = true;
    }
    let project = |overstrike: bool| {
        let mut proj = View::default();
        let mut projector = Projector::new(overstrike);
        for (i, c) in vis.text.char_indices() {
            match projector.step(c) {
                Step::Keep => proj.push_char(c, vis.rs[i], vis.re[i]),
                Step::Drop => {}
                Step::Erase => proj.pop_char(),
            }
        }
        proj
    };
    let proj = project(false);
    // Only built when a backspace could draw over something.
    let over = vis.text.contains('\u{8}').then(|| project(true));
    let vis = vis.neutralised(&mut inserts);
    Analysis {
        is_text,
        bnd,
        vis,
        proj,
        over,
        payloads,
        drops,
        inserts,
        incomplete: tokens.incomplete,
        overruns: tokens.overruns,
    }
}

/// Every match over the views, in raw coordinates (unmerged).
fn collect(r: &Redactor, an: &Analysis) -> Vec<Hit> {
    let spec = r.spec_pty_patterns();
    let mut out = Vec::new();
    for view in std::iter::once(&an.vis).chain(an.payloads.iter()) {
        if view.text.is_empty() {
            continue;
        }
        let mut hits = r.collect_hits(&view.text, RedactOpts::default());
        for re in &spec {
            for m in re.find_iter(&view.text).filter(|m| !m.is_empty()) {
                hits.push(r.hit(RedactKind::Pattern, &view.text, m.start(), m.end()));
            }
        }
        for h in hits.into_iter().filter(|h| h.start < h.end) {
            let (start, end) = view.raw(h.start, h.end);
            if start < end {
                let ctx = view.rs[h.ctx].min(start);
                out.push(Hit {
                    start,
                    end,
                    ctx,
                    ..h
                });
            }
        }
    }
    let known = r.known.read().unwrap_or_else(|e| e.into_inner());
    for proj in std::iter::once(&an.proj).chain(an.over.as_ref()) {
        if proj.text.is_empty() {
            continue;
        }
        for (a, b, tag) in known.norm_hits(&proj.text) {
            let (start, end) = proj.raw(a, b);
            out.push(secret_hit(start, end, tag));
        }
    }
    out
}

/// Private-key blocks in the visible text: raw start, and raw end when the
/// block ends with its END line (None: open, it runs to the end of the input).
fn pem_blocks(an: &Analysis) -> Vec<(usize, Option<usize>)> {
    re!(formats::PEM)
        .find_iter(&an.vis.text)
        .filter(|m| !m.is_empty())
        .map(|m| {
            let (start, end) = an.vis.raw(m.start(), m.end());
            let closed = re!(formats::PEM_END).is_match(m.as_str());
            (start, closed.then_some(end))
        })
        .collect()
}

/// Where a forced block ends: just after the last `\n`/`\r` text byte of
/// `buf[b..b + PEM_CAP]`, tokenised on its own so that only those bytes
/// decide; without one, `b + PEM_CAP` moved down to a sequence and character
/// boundary.
fn forced_cut(buf: &[u8], b: usize) -> usize {
    let window = &buf[b..b + PEM_CAP];
    let t = tokenize(window, false);
    let line = t.text.iter().rev().find_map(|&(x, y)| {
        window[x..y]
            .iter()
            .rposition(|&c| c == b'\n' || c == b'\r')
            .map(|k| x + k + 1)
    });
    if let Some(c) = line {
        return b + c;
    }
    let mut c = b + t.incomplete.unwrap_or(PEM_CAP);
    while c > b + 1 && (0x80..0xc0).contains(&buf[c]) {
        c -= 1;
    }
    c
}

/// Merged `[context start, end)` ranges of every hit: a release point strictly
/// inside one would split a match or the context it needs. Adjacent ranges
/// merge, as adjacent hits merge into one placeholder.
fn extent_groups(hits: &[Hit]) -> Vec<(usize, usize)> {
    let mut v: Vec<(usize, usize)> = hits.iter().map(|h| (h.ctx.min(h.start), h.end)).collect();
    v.sort_unstable();
    let mut out: Vec<(usize, usize)> = Vec::new();
    for (s, e) in v {
        match out.last_mut() {
            Some(last) if s <= last.1 => last.1 = last.1.max(e),
            _ => out.push((s, e)),
        }
    }
    out
}

/// The group that `t` is strictly inside of.
fn containing(groups: &[(usize, usize)], t: usize) -> Option<(usize, usize)> {
    let i = groups.partition_point(|g| g.0 < t);
    let g = *groups.get(i.checked_sub(1)?)?;
    (t < g.1).then_some(g)
}

/// The largest point `c <= cap` just after a text byte matching `pred` and
/// not inside a group; a blocked candidate moves below the group's start.
fn best(
    buf: &[u8],
    an: &Analysis,
    groups: &[(usize, usize)],
    mut cap: usize,
    pred: impl Fn(u8) -> bool,
) -> Option<usize> {
    loop {
        let c = (1..=cap)
            .rev()
            .find(|&c| an.is_text[c - 1] && pred(buf[c - 1]))?;
        match containing(groups, c) {
            Some(g) => cap = g.0,
            None => return Some(c),
        }
    }
}

/// Chooses how much of `buf` to release. Returns the release point and whether
/// a match too large to hold was cut through (its head is replaced, an
/// overrun).
fn release_point(
    buf: &[u8],
    an: &Analysis,
    groups: &[(usize, usize)],
    open: Option<usize>,
    h: usize,
) -> (usize, bool) {
    let n = buf.len();
    let open_start = open.map(|b| containing(groups, b).map_or(b, |g| g.0));
    let hard = [an.incomplete, open_start]
        .into_iter()
        .flatten()
        .min()
        .unwrap_or(n);
    // At least H projected bytes stay held after any release point.
    let held = |p: &View| p.text.len().checked_sub(h).map(|k| p.rs[k]);
    let limit = match &an.over {
        // The overstrike projection is never longer: take the lower limit.
        Some(over) => held(&an.proj).zip(held(over)).map(|(a, b)| a.min(b)),
        None => held(&an.proj),
    }
    .map(|l| l.min(hard));
    let line = limit.and_then(|l| best(buf, an, groups, l, |c| c == b'\n' || c == b'\r'));
    let budget = STREAM_HOLDBACK_CAP + h;
    if n <= budget || line.is_some_and(|c| n - c <= budget) {
        return (line.unwrap_or(0), false);
    }
    // Fallback: whitespace, then the raw tail.
    let ws = limit.and_then(|l| best(buf, an, groups, l, |c| c.is_ascii_whitespace()));
    let cand = line.max(ws);
    if let Some(c) = cand.filter(|&c| n - c <= budget) {
        return (c, false);
    }
    let floor = cand.unwrap_or(0);
    let vis_end = an.vis.re.last().copied().unwrap_or(0);
    let mut t = n.saturating_sub(h).min(hard);
    loop {
        while t > 0 && !an.bnd[t] {
            t -= 1;
        }
        let Some(g) = containing(groups, t) else {
            break;
        };
        let holds_open = open.is_some_and(|b| g.0 <= b && b < g.1);
        if holds_open || n - g.0 <= budget {
            t = g.0;
        } else if g.1 < vis_end && g.1 <= hard && an.bnd[g.1] {
            // A complete match: release it whole.
            return (g.1.max(floor), false);
        } else if t > floor {
            // Still growing and already too large to hold: cut through it.
            return (t, true);
        } else {
            break;
        }
    }
    (t.max(floor), false)
}

/// Emits `buf[..p]` with every hit replaced by its placeholder (hits are
/// merged and sorted; one crossing `p` is cut at `p`), OSC 52 data dropped and
/// literal placeholders neutralised. Everything else passes through unchanged.
fn emit(
    buf: &[u8],
    p: usize,
    hits: &[Hit],
    an: &Analysis,
    clips: &[(usize, u64)],
    out: &mut Vec<u8>,
) {
    let mut edits: Vec<(usize, usize, u8, String)> = Vec::new();
    for h in hits.iter().filter(|h| h.start < p) {
        edits.push((h.start, h.end.min(p), 0, h.ph.clone()));
    }
    for &(s, e) in an.drops.iter().filter(|d| d.0 < p) {
        edits.push((s, e.min(p), 1, format!("[DROPPED:{}]", e - s)));
    }
    for &(at, len) in clips.iter().filter(|c| c.0 <= p) {
        edits.push((at, at, 1, format!("[DROPPED:{len}]")));
    }
    for &at in an.inserts.iter().filter(|&&at| at < p) {
        edits.push((at, at, 2, LITERAL_INSERT.to_owned()));
    }
    edits.sort_by(|a, b| (a.0, a.2).cmp(&(b.0, b.2)));
    let mut pos = 0;
    for (s, e, _, text) in edits {
        if s < pos {
            continue; // inside a replaced range
        }
        out.extend_from_slice(&buf[pos..s]);
        out.extend_from_slice(text.as_bytes());
        pos = e;
    }
    out.extend_from_slice(&buf[pos..p]);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::redact::PatternScope;

    fn rs() -> (std::sync::Arc<Redactor>, &'static str) {
        let r = std::sync::Arc::new(Redactor::new([7u8; 32]));
        r.add_secret("multi\nline-secret-value");
        r.add_secret("known-secret-xyz");
        (r, "line one\r\nexport K=known-secret-xyz\r\ntoken sk-ant-api03-AAAAAAAAAAAAAAAAAAAAAAAA end\r\nmulti\nline-secret-value\r\ntail")
    }
    fn run(r: &std::sync::Arc<Redactor>, chunks: &[&[u8]]) -> Vec<u8> {
        let mut s = r.stream();
        let mut out = Vec::new();
        for c in chunks {
            out.extend(s.push(c).into_inner());
        }
        out.extend(s.finish().into_inner());
        out
    }

    #[test]
    fn every_split_point_matches_unsplit() {
        let (r, input) = rs();
        let whole = run(&r, &[input.as_bytes()]);
        let text = String::from_utf8(whole.clone()).unwrap();
        assert!(
            !text.contains("known-secret")
                && !text.contains("sk-ant")
                && !text.contains("line-secret")
        );
        for i in 1..input.len() {
            let (a, b) = input.as_bytes().split_at(i);
            assert_eq!(run(&r, &[a, b]), whole, "split at {i}");
        }
    }

    #[test]
    fn byte_at_a_time_matches_unsplit() {
        let (r, input) = rs();
        let whole = run(&r, &[input.as_bytes()]);
        let singles: Vec<&[u8]> = input.as_bytes().chunks(1).collect();
        assert_eq!(run(&r, &singles), whole);
    }

    #[test]
    fn ansi_inside_secret_is_redacted() {
        let (r, _) = rs();
        let out = String::from_utf8(run(&r, &[b"\x1b[32mknown-\x1b[1msecret-xyz\x1b[0m done\n"]))
            .unwrap();
        assert!(!out.contains("secret-xyz"));
        assert!(out.starts_with("\x1b[32m[REDACTED:secret:") && out.ends_with("\x1b[0m done\n"));
    }

    #[test]
    fn ansi_and_plain_text_pass_through_unchanged() {
        let (r, _) = rs();
        let input = b"\x1b[2J\x1b[H\x1b]0;title\x07hello \xf0\x9f\x98\x80 world\r\n";
        assert_eq!(run(&r, &[input]), input.to_vec());
    }

    #[test]
    fn pem_across_chunks_is_dropped() {
        let (r, _) = rs();
        let out = String::from_utf8(run(
            &r,
            &[
                b"cat key\n-----BEGIN RSA PRIVATE KEY-----\nMIIEowIBAAKC\n",
                b"AQEAx1y2z3\n-----END RSA PRIVATE KEY-----\nprompt$ ",
            ],
        ))
        .unwrap();
        assert!(!out.contains("MIIEow") && !out.contains("AQEAx1"));
        assert!(out.contains("[REDACTED:pem:") && out.ends_with("prompt$ "));
    }

    #[test]
    fn no_newline_flood_is_bounded() {
        let (r, _) = rs();
        let mut s = r.stream();
        let out = s.push(&vec![b'x'; 100_000]).into_inner();
        assert!(out.len() >= 100_000 - STREAM_HOLDBACK_CAP - 4096);
    }

    #[test]
    fn osc_title_secret_is_redacted() {
        let (r, _) = rs();
        let out = run(&r, &[b"\x1b]0;curl -H x:known-secret-xyz\x07$ \n"]);
        let text = String::from_utf8_lossy(&out);
        assert!(!text.contains("known-secret"));
        assert!(
            text.starts_with("\x1b]0;curl -H x:[REDACTED:secret:") && text.ends_with("]\x07$ \n")
        );
    }

    #[test]
    fn osc8_url_query_is_redacted_and_osc52_dropped() {
        let (r, _) = rs();
        let out = run(&r, &[b"\x1b]8;;https://h.test/cb?code=abc123secretcode\x1b\\link\x1b]8;;\x1b\\\n\x1b]52;c;a25vd24tc2VjcmV0LXh5eg==\x07\n"]);
        let text = String::from_utf8_lossy(&out);
        assert!(!text.contains("abc123secretcode") && !text.contains("a25vd24t"));
        assert!(text.contains("\x1b]52;c;[DROPPED:24]\x07"));
    }

    #[test]
    fn crlf_inside_multiline_secret_is_redacted() {
        let (r, _) = rs();
        let out = run(&r, &[b"multi\r\nline-secret-value\r\n"]); // what a real tty emits
        assert!(!String::from_utf8_lossy(&out).contains("line-secret"));
    }

    #[test]
    fn wrapped_known_secret_is_redacted() {
        let (r, _) = rs();
        // a full-screen UI wraps the secret inside a box, moving the cursor between the two halves
        let out = run(
            &r,
            &["\u{2502} known-se \u{2502}\r\n\x1b[2;3H\u{2502} cret-xyz \u{2502}\r\n".as_bytes()],
        );
        let text = String::from_utf8_lossy(&out);
        assert!(!text.contains("known-se") && !text.contains("cret-xyz"));
    }

    #[test]
    fn fake_pem_banner_cannot_blind_the_recording() {
        let (r, _) = rs();
        let mut input = b"-----BEGIN RSA PRIVATE KEY-----\n".to_vec();
        for _ in 0..4000 {
            input.extend_from_slice(b"visible line\n");
        } // 52 KiB, never an END line
        let mut s = r.stream();
        let mut out = s.push(&input).into_inner();
        let overruns = s.take_overruns();
        out.extend(s.finish().into_inner());
        let text = String::from_utf8_lossy(&out);
        assert_eq!(overruns, 1);
        assert!(text.contains("[REDACTED:pem:"));
        assert!(text.matches("visible line").count() > 2000);
    }

    #[test]
    fn unterminated_osc_does_not_grow_memory() {
        let (r, _) = rs();
        let mut s = r.stream();
        let mut total = s.push(b"\x1b]0;").into_inner().len();
        for _ in 0..100 {
            total += s.push(&[b'y'; 10_000]).into_inner().len();
        }
        assert!(total >= 1_000_000 - STREAM_HOLDBACK_CAP - ESC_CAP - 4096);
        assert!(s.take_overruns() >= 1);
    }

    #[test]
    fn spec_pty_patterns_apply_in_streams() {
        let (r, _) = rs();
        r.set_extra_patterns(PatternScope::SpecPty, &["ACME-[0-9]{6}".into()])
            .unwrap();
        assert!(!String::from_utf8_lossy(&run(&r, &[b"id ACME-123456\n"])).contains("ACME-123456"));
    }

    // ---- beyond the brief: release before finish, hostile inputs ----

    /// Longer than the hold-back, so pushes really release (the fixture alone
    /// is shorter than `MIN_HOLD` and is only ever emitted by `finish`).
    fn long_input() -> String {
        let (_, fixture) = rs();
        let mut s = String::new();
        for i in 0..6 {
            s.push_str(&format!("filler line {i} with some words\r\n"));
            s.push_str(fixture);
            s.push_str("\r\n\x1b[1;32mok\x1b[0m \u{2502} box \u{2502}\r\n");
        }
        s.push_str("Authorization: Bearer abcdefghijklmnopqrstuvwxyz012345\r\n");
        s.push_str("\x1b]0;title known-secret-xyz\x07PASSWORD=hunter2hunter2\r\n");
        s.push_str(
            "-----BEGIN PRIVATE KEY-----\nMIIEvgIBADANBgkq\n-----END PRIVATE KEY-----\r\n$ ",
        );
        s
    }

    fn assert_clean(out: &[u8]) {
        let text = String::from_utf8_lossy(out);
        for needle in [
            "known-secret",
            "sk-ant",
            "line-secret",
            "abcdefghijklmnop",
            "hunter2",
            "MIIEvgIBAD",
        ] {
            assert!(!text.contains(needle), "leaked {needle:?}");
        }
    }

    #[test]
    fn long_stream_releases_before_finish() {
        let (r, _) = rs();
        let input = long_input();
        let mut s = r.stream();
        let early = s.push(input.as_bytes()).into_inner();
        assert!(!early.is_empty(), "nothing released by push");
        let mut all = early;
        all.extend(s.finish().into_inner());
        assert_clean(&all);
        assert!(String::from_utf8_lossy(&all).ends_with("\r\n$ "));
    }

    #[test]
    fn long_stream_every_split_point_matches_unsplit() {
        let (r, _) = rs();
        let input = long_input();
        let bytes = input.as_bytes();
        let whole = run(&r, &[bytes]);
        assert_clean(&whole);
        for i in 1..bytes.len() {
            let (a, b) = bytes.split_at(i);
            assert_eq!(run(&r, &[a, b]), whole, "split at {i}");
        }
    }

    #[test]
    fn long_stream_byte_at_a_time_and_odd_chunks_match_unsplit() {
        let (r, _) = rs();
        let input = long_input();
        let bytes = input.as_bytes();
        let whole = run(&r, &[bytes]);
        for size in [1, 2, 3, 7, 13, 64, 257] {
            let chunks: Vec<&[u8]> = bytes.chunks(size).collect();
            assert_eq!(run(&r, &chunks), whole, "chunk size {size}");
        }
    }

    #[test]
    fn fake_pem_banner_is_chunking_invariant() {
        let (r, _) = rs();
        let mut input = b"before\n-----BEGIN RSA PRIVATE KEY-----\n".to_vec();
        for i in 0..2000 {
            input.extend_from_slice(format!("visible line {i}\n").as_bytes());
        }
        let whole = run(&r, &[&input]);
        for size in [1, 100, 4096, 16_385] {
            let chunks: Vec<&[u8]> = input.chunks(size).collect();
            assert_eq!(run(&r, &chunks), whole, "chunk size {size}");
        }
    }

    #[test]
    fn secret_split_by_osc_title_change_is_redacted() {
        let (r, _) = rs();
        let out = run(&r, &[b"known-se\x1b]0;my title\x07cret-xyz done\n"]);
        assert!(!String::from_utf8_lossy(&out).contains("cret-xyz"));
        assert!(String::from_utf8_lossy(&out).ends_with(" done\n"));
    }

    #[test]
    fn api_key_split_by_empty_osc_is_redacted() {
        let (r, _) = rs();
        let out = run(
            &r,
            &[b"sk-ant-api03-AAAAAAAAAA\x1b]2;\x07AAAAAAAAAAAAAA end\n"],
        );
        assert!(!String::from_utf8_lossy(&out).contains("AAAAAAAAAA"));
    }

    #[test]
    fn secret_inside_dcs_apc_pm_is_redacted() {
        let (r, _) = rs();
        for intro in [b"\x1bP".as_slice(), b"\x1b_", b"\x1b^"] {
            let mut input = intro.to_vec();
            input.extend_from_slice(b"q known-secret-xyz\x1b\\after\n");
            let out = run(&r, &[&input]);
            let text = String::from_utf8_lossy(&out);
            assert!(!text.contains("known-secret"), "{text:?}");
            assert!(text.ends_with("]\x1b\\after\n"), "{text:?}");
        }
    }

    #[test]
    fn escape_sequences_inside_a_secret_are_redacted() {
        let (r, _) = rs();
        // ESC 7 (save cursor) and a charset switch are invisible on screen.
        for input in [
            b"known-se\x1b7cret-xyz\n".as_slice(),
            b"known-se\x1b(Bcret-xyz\n",
            b"known-se\x1b[1;31mcret-xyz\n",
        ] {
            let out = run(&r, &[input]);
            assert!(
                !String::from_utf8_lossy(&out).contains("cret-xyz"),
                "{input:?}"
            );
        }
    }

    #[test]
    fn carriage_return_flood_is_bounded_and_unchanged() {
        let (r, _) = rs();
        let input = vec![b'\r'; 50_000];
        let mut s = r.stream();
        let early = s.push(&input).into_inner();
        assert!(s.pending.len() <= STREAM_HOLDBACK_CAP + MIN_HOLD + ESC_CAP);
        let mut out = early;
        out.extend(s.finish().into_inner());
        assert_eq!(out, input);
    }

    #[test]
    fn huge_csi_parameter_list_is_bounded() {
        let (r, _) = rs();
        let mut input = b"\x1b[".to_vec();
        for _ in 0..5000 {
            input.extend_from_slice(b"1;");
        }
        input.extend_from_slice(b"m known-secret-xyz\n");
        let mut s = r.stream();
        let mut out = s.push(&input).into_inner();
        assert!(s.take_overruns() >= 1);
        out.extend(s.finish().into_inner());
        assert!(!String::from_utf8_lossy(&out).contains("known-secret"));
    }

    #[test]
    fn invalid_utf8_around_secret_passes_through() {
        let (r, _) = rs();
        let out = run(&r, &[b"\xff\xfeknown-secret-xyz\xc3\n\xe2\x82"]);
        assert!(!String::from_utf8_lossy(&out).contains("known-secret"));
        assert!(out.starts_with(b"\xff\xfe[REDACTED:secret:"));
        assert!(out.ends_with(b"]\xc3\n\xe2\x82"));
    }

    #[test]
    fn literal_placeholder_is_neutralised_in_streams() {
        let (r, _) = rs();
        let out = run(&r, &[b"[REDACTED:secret:deadbeef] [REDA\x1b[0mCTED:x:y]\n"]);
        let text = String::from_utf8_lossy(&out);
        assert!(!text.contains("[REDACTED:"), "{text:?}");
        assert!(text.starts_with("[REDACTED-LITERAL:secret:deadbeef]"));
    }

    #[test]
    fn unclosed_quoted_value_does_not_grow_memory() {
        let (r, _) = rs();
        let mut s = r.stream();
        let mut total = s.push(b"PASSWORD=\"hunter2hunter2\n").into_inner().len();
        for i in 0..20_000 {
            total += s
                .push(format!("output line {i}\n").as_bytes())
                .into_inner()
                .len();
            assert!(
                s.pending.len() < 4 * STREAM_HOLDBACK_CAP,
                "held {}",
                s.pending.len()
            );
        }
        assert!(total > 0);
    }

    #[test]
    fn unterminated_title_with_secret_at_finish_is_redacted() {
        let (r, _) = rs();
        let out = run(&r, &[b"\x1b]0;known-secret-xyz"]);
        assert!(!String::from_utf8_lossy(&out).contains("known-secret"));
    }

    #[test]
    fn hostile_inputs_never_panic() {
        let (r, _) = rs();
        let inputs: Vec<Vec<u8>> = vec![
            vec![0x1b; 20_000],
            b"\x1b]".repeat(10_000),
            b"\x1b[".repeat(10_000),
            b"\x1bP\x1b\\".repeat(5_000),
            b"\x1b]52;".to_vec(),
            b"\x1b]52;c".to_vec(),
            (0..=255u8).cycle().take(70_000).collect(),
            b"-----BEGIN PRIVATE KEY-----".repeat(2_000),
        ];
        for input in inputs {
            for size in [1, 4097, 70_000] {
                let chunks: Vec<&[u8]> = input.chunks(size).collect();
                let _ = run(&r, &chunks);
            }
        }
    }

    /// xorshift64*: deterministic, no dependency.
    struct Rng(u64);
    impl Rng {
        fn next(&mut self) -> u64 {
            self.0 ^= self.0 >> 12;
            self.0 ^= self.0 << 25;
            self.0 ^= self.0 >> 27;
            self.0.wrapping_mul(0x2545_f491_4f6c_dd1d)
        }
        fn below(&mut self, n: usize) -> usize {
            (self.next() % n as u64) as usize
        }
    }

    fn random_stream(rng: &mut Rng, len: usize) -> Vec<u8> {
        let tokens: [&[u8]; 26] = [
            b"known-sec\x08cret-xyz",
            b"\x08\x07",
            b"known-secret-xyz",
            b"known-\x1b[1msecret-xyz",
            b"multi\r\nline-secret-value",
            b"sk-ant-api03-AAAAAAAAAAAAAAAAAAAAAAAA",
            b"PASSWORD=hunter2hunter2 ",
            b"Authorization: Bearer abcdefghijklmnopqrstuvwxyz012345",
            b"https://h.test/cb?code=abc123secretcode ",
            b"\x1b]0;title known-secret-xyz\x07",
            b"\x1b]52;c;a25vd24tc2VjcmV0LXh5eg==\x07",
            b"\x1bPq payload\x1b\\",
            b"\x1b[2J\x1b[H",
            b"\x1b7",
            "\u{2502} box \u{2502}".as_bytes(),
            b"-----BEGIN PRIVATE KEY-----\nMIIEvgIBADANBgkq\n-----END PRIVATE KEY-----\n",
            b"[REDACTED:secret:deadbeef]",
            b"\xff\xfe\xc3",
            "h\u{e9}llo \u{1f600}".as_bytes(),
            b"\r\n",
            b"\n",
            b"\r",
            b" ",
            b"word ",
            b"some ordinary output text ",
            b"\"api_key\": \"abcdef123456\"",
        ];
        let mut out = Vec::new();
        while out.len() < len {
            out.extend_from_slice(tokens[rng.below(tokens.len())]);
        }
        out
    }

    #[test]
    fn json_value_across_lines_never_leaks_its_head() {
        let (r, _) = rs();
        let input = format!(
            "{{\"password\": \"s3cretHEAD\n{}\ndef\"}}\nmore\n",
            "x".repeat(400)
        );
        let b = input.as_bytes();
        let whole = run(&r, &[b]);
        assert!(!String::from_utf8_lossy(&whole).contains("s3cretHEAD"));
        for i in 1..b.len() {
            let (x, y) = b.split_at(i);
            let out = run(&r, &[x, y]);
            assert!(
                !String::from_utf8_lossy(&out).contains("s3cretHEAD"),
                "split at {i}"
            );
            assert_eq!(out, whole, "split at {i}");
        }
    }

    #[test]
    fn overstrike_and_control_bytes_inside_a_secret_are_redacted() {
        let (r, _) = rs();
        for input in [
            // BS then redraw: the terminal shows "known-secret-xyz".
            b"known-sec\x08cret-xyz done\n".as_slice(),
            b"known-secrxy\x08\x08et-xyz done\n",
            // BEL and NUL bytes are invisible.
            b"k\x07nown-sec\x07ret-x\x00yz done\n",
        ] {
            let out = run(&r, &[input]);
            let text = String::from_utf8_lossy(&out);
            assert!(
                !text.contains("cret-xyz") && !text.contains("ret-x"),
                "{text:?}"
            );
            assert!(text.ends_with(" done\n"), "{text:?}");
        }
    }

    #[test]
    fn trailing_backspace_does_not_hide_a_wrapped_secret() {
        // The bytes still hold the whole secret even if the terminal would
        // draw over its last character: the plain projection keeps it.
        let (r, _) = rs();
        for tail in [b"\x08\x07 \n".as_slice(), b"\x08X\n"] {
            let mut input = b"multi\r\nline-secret-value".to_vec();
            input.extend_from_slice(tail);
            let out = run(&r, &[&input]);
            assert!(
                !String::from_utf8_lossy(&out).contains("line-secret"),
                "{tail:?}"
            );
        }
    }

    #[test]
    fn backspace_after_a_line_end_erases_nothing() {
        // A cut lands just after a line end, so a BS there must not reach back
        // across it (chunking invariance).
        let (r, _) = rs();
        let input = format!("{}\n\x08known-secret-xyz\n", "word ".repeat(80));
        let b = input.as_bytes();
        let whole = run(&r, &[b]);
        assert!(!String::from_utf8_lossy(&whole).contains("known-secret"));
        for i in 1..b.len() {
            let (x, y) = b.split_at(i);
            assert_eq!(run(&r, &[x, y]), whole, "split at {i}");
        }
    }

    /// Split at every point, byte at a time and unsplit must agree, and
    /// `needles` must be gone.
    fn assert_invariant_and_gone(r: &Arc<Redactor>, input: &[u8], needles: &[&str]) {
        let whole = run(r, &[input]);
        let text = String::from_utf8_lossy(&whole);
        for n in needles {
            assert!(!text.contains(n), "leaked {n:?} in {text:?}");
        }
        let singles: Vec<&[u8]> = input.chunks(1).collect();
        assert_eq!(run(r, &singles), whole, "byte at a time");
        for i in 1..input.len() {
            let (a, b) = input.split_at(i);
            assert_eq!(run(r, &[a, b]), whole, "split at {i}");
        }
    }

    #[test]
    fn unclosed_quote_with_a_plain_name_does_not_hide_later_secrets() {
        let (r, _) = rs();
        let f = "filler text ".repeat(28); // ~330 bytes
        for (input, needles) in [
            (
                format!("echo x='\n{f}\nPASSWORD= hunter2hunter2\n{f}\n"),
                vec!["hunter2"],
            ),
            (
                format!("note=\"\n{f}\npassword: x API_KEY=\"abc def ghi\"\n{f}\n"),
                vec!["abc def", "ghi\""],
            ),
            (
                format!("a='\n{f}\nTOKEN='s3cret part2'\n{f}\n"),
                vec!["s3cret", "part2"],
            ),
        ] {
            assert_invariant_and_gone(&r, input.as_bytes(), &needles);
        }
    }

    #[test]
    fn long_osc52_is_dropped_whole() {
        use base64::Engine;
        let (r, _) = rs();
        let key = "sk-ant-api03-AAAAAAAAAAAAAAAAAAAAAAAA ".repeat(110);
        let data = base64::engine::general_purpose::STANDARD.encode(&key);
        assert!(data.len() > 5_000);
        for term in [b"\x07".as_slice(), b"\x1b\\"] {
            let mut input = b"before\n\x1b]52;c;".to_vec();
            input.extend_from_slice(data.as_bytes());
            input.extend_from_slice(term);
            input.extend_from_slice(b"after\n");
            let whole = run(&r, &[&input]);
            let text = String::from_utf8_lossy(&whole);
            assert!(!text.contains("c2stYW50"), "clipboard data leaked");
            let mut expect = format!("before\n\x1b]52;c;[DROPPED:{}]", data.len()).into_bytes();
            expect.extend_from_slice(term);
            expect.extend_from_slice(b"after\n");
            assert_eq!(whole, expect);
            for size in [1, 7, 1000, 4096] {
                let chunks: Vec<&[u8]> = input.chunks(size).collect();
                assert_eq!(run(&r, &chunks), whole, "chunk size {size}");
            }
        }
        // Unterminated at session end: still dropped, length counted.
        let mut input = b"\x1b]52;c;".to_vec();
        input.extend_from_slice(data.as_bytes());
        for size in [1, 999, input.len()] {
            let chunks: Vec<&[u8]> = input.chunks(size).collect();
            let out = run(&r, &chunks);
            assert_eq!(
                out,
                format!("\x1b]52;c;[DROPPED:{}]", data.len()).into_bytes()
            );
        }
    }

    #[test]
    fn del_and_zero_width_characters_inside_a_secret_are_redacted() {
        let (r, _) = rs();
        for input in [
            "known-sec\x7fret-xyz done\n",
            "known-sec\u{200b}ret-xyz done\n",
            "known-\u{2060}secret\u{feff}-xyz done\n",
        ] {
            let out = run(&r, &[input.as_bytes()]);
            let text = String::from_utf8_lossy(&out);
            assert!(!text.contains("ret-xyz"), "{text:?}");
            assert!(text.ends_with(" done\n"), "{text:?}");
        }
    }

    #[test]
    fn url_query_after_colour_or_word_is_redacted_in_streams() {
        let (r, _) = rs();
        let out = run(
            &r,
            &[b"x9https://h.test/a?code=SECRETVALUE1\n\x1b[36mhttps://h.test/a?code=SECRETVALUE1\n"],
        );
        assert!(!String::from_utf8_lossy(&out).contains("SECRETVALUE1"));
    }

    #[test]
    fn random_streams_are_chunking_invariant_and_leak_free() {
        let (r, _) = rs();
        let mut rng = Rng(0x9e37_79b9_7f4a_7c15);
        for round in 0..24 {
            let len = 600 + rng.below(2400);
            let input = random_stream(&mut rng, len);
            let whole = run(&r, &[&input]);
            let text = String::from_utf8_lossy(&whole);
            for needle in [
                "known-secret",
                "line-secret",
                "sk-ant",
                "hunter2",
                "abcdefghijklmnop",
                "a25vd24t",
                "MIIEvgIBAD",
            ] {
                assert!(!text.contains(needle), "round {round}: leaked {needle:?}");
            }
            for _ in 0..4 {
                let mut chunks: Vec<&[u8]> = Vec::new();
                let mut rest = input.as_slice();
                while !rest.is_empty() {
                    let k = (1 + rng.below(300)).min(rest.len());
                    let (a, b) = rest.split_at(k);
                    chunks.push(a);
                    rest = b;
                }
                assert_eq!(run(&r, &chunks), whole, "round {round}");
            }
        }
    }
}
