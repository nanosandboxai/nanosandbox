//! Server-sent events through the proxy. Every event passes through
//! unchanged except the legacy SSE transport's `endpoint` event, whose URL is
//! rewritten to the route path so the agent posts back through the proxy.

use bytes::Bytes;
use url::Url;

/// The URL in an `endpoint` event as a path on the proxy: `prefix` + path +
/// query. A relative URL resolves against `upstream` (the URL the stream came
/// from). Anything not on `upstream`'s origin is refused, so the proxy never
/// sends a bearer to another server.
#[allow(clippy::result_unit_err)]
pub fn rewrite_endpoint(data: &str, upstream: &Url, prefix: &str) -> Result<String, ()> {
    let url = upstream.join(data).map_err(|_| ())?;
    if !matches!(url.scheme(), "http" | "https") || url.origin() != upstream.origin() {
        return Err(());
    }
    let mut out = format!("{prefix}{}", url.path());
    if let Some(q) = url.query() {
        out.push('?');
        out.push_str(q);
    }
    Ok(out)
}

/// Longest `event: endpoint` line (`event: endpoint` is 15 bytes); a line in
/// pass-through mode keeps only this many bytes to recognise it.
const PEEK: usize = 16;
/// Most bytes held while the type of an event is not known yet.
const MAX_HELD: usize = 1024 * 1024;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Mode {
    /// No `event:` field seen in this event yet: lines are held.
    Undecided,
    /// Not an endpoint event: bytes go out as they arrive.
    Pass,
    /// An endpoint event: held until its blank line, then rewritten.
    Endpoint,
}

struct Line {
    text: Vec<u8>,
    term: Vec<u8>,
}

/// The result of [`SseRewriter::feed`].
pub(crate) struct Fed {
    /// Bytes to send on (also when `stop`: what came before the refusal).
    pub(crate) out: Bytes,
    /// An endpoint on another origin: end the stream with an error after
    /// `out`.
    pub(crate) stop: bool,
}

/// Incremental SSE parser that rewrites `endpoint` events. Feed it upstream
/// chunks; it returns what to send on and whether to end the stream.
pub(crate) struct SseRewriter {
    upstream: Url,
    prefix: String,
    mode: Mode,
    /// Complete lines of the current event (Undecided, Endpoint).
    held: Vec<Line>,
    held_bytes: usize,
    /// The current line: all of it (Undecided, Endpoint) or its first
    /// [`PEEK`] bytes (Pass, where the rest has already gone out).
    cur: Vec<u8>,
    cur_len: usize,
    /// The last line ended with `\r`; a `\n` right after belongs to it.
    after_cr: bool,
    /// The last line ended up in `held` (so its `\n` goes there too).
    last_held: bool,
    /// No line has ended yet (a leading BOM is dropped).
    first_line: bool,
    stopped: bool,
}

/// `(field, value)` of an SSE line; a comment has the field `""`.
fn field(line: &[u8]) -> (&[u8], &[u8]) {
    if line.first() == Some(&b':') {
        return (b"", &line[1..]);
    }
    match line.iter().position(|&b| b == b':') {
        Some(i) => {
            let v = &line[i + 1..];
            (&line[..i], v.strip_prefix(b" ").unwrap_or(v))
        }
        None => (line, b""),
    }
}

impl SseRewriter {
    pub(crate) fn new(upstream: Url, prefix: String) -> Self {
        SseRewriter {
            upstream,
            prefix,
            mode: Mode::Undecided,
            held: Vec::new(),
            held_bytes: 0,
            cur: Vec::new(),
            cur_len: 0,
            after_cr: false,
            last_held: false,
            first_line: true,
            stopped: false,
        }
    }

    /// Parse `chunk`: what to send on, and whether the stream must end
    /// after it.
    pub(crate) fn feed(&mut self, chunk: &[u8]) -> Fed {
        let mut out = Vec::new();
        // Once stopped, stay stopped: nothing after the refused event goes out.
        let stop = self.stopped || self.feed_into(&mut out, chunk).is_err();
        self.stopped = stop;
        Fed {
            out: Bytes::from(out),
            stop,
        }
    }

    fn feed_into(&mut self, out: &mut Vec<u8>, chunk: &[u8]) -> Result<(), ()> {
        let mut i = 0;
        while i < chunk.len() {
            if self.after_cr {
                self.after_cr = false;
                if chunk[i] == b'\n' {
                    match self.held.last_mut() {
                        Some(l) if self.last_held => l.term.push(b'\n'),
                        _ => out.push(b'\n'),
                    }
                    i += 1;
                    continue;
                }
            }
            match chunk[i..].iter().position(|&b| b == b'\n' || b == b'\r') {
                None => {
                    self.partial(out, &chunk[i..])?;
                    break;
                }
                Some(p) => {
                    let term = chunk[i + p];
                    self.partial(out, &chunk[i..i + p])?;
                    self.end_line(out, term)?;
                    self.after_cr = term == b'\r';
                    i += p + 1;
                }
            }
        }
        Ok(())
    }

    /// Part of the current line (no terminator).
    fn partial(&mut self, out: &mut Vec<u8>, bytes: &[u8]) -> Result<(), ()> {
        if bytes.is_empty() {
            return Ok(());
        }
        match self.mode {
            Mode::Pass => {
                out.extend_from_slice(bytes);
                let room = PEEK.saturating_sub(self.cur.len());
                self.cur.extend_from_slice(&bytes[..room.min(bytes.len())]);
                self.cur_len += bytes.len();
            }
            Mode::Undecided | Mode::Endpoint => {
                self.cur.extend_from_slice(bytes);
                self.cur_len += bytes.len();
                if self.held_bytes + self.cur_len > MAX_HELD {
                    if self.mode == Mode::Endpoint {
                        return Err(());
                    }
                    // Too long to hold: send it on and stop waiting for an
                    // `event:` field (a late `event: endpoint` ends the stream).
                    self.flush_held(out);
                    out.extend_from_slice(&self.cur);
                    self.cur.truncate(PEEK);
                    self.mode = Mode::Pass;
                }
            }
        }
        Ok(())
    }

    fn flush_held(&mut self, out: &mut Vec<u8>) {
        for l in self.held.drain(..) {
            out.extend_from_slice(&l.text);
            out.extend_from_slice(&l.term);
        }
        self.held_bytes = 0;
    }

    fn end_line(&mut self, out: &mut Vec<u8>, term: u8) -> Result<(), ()> {
        let mut text = std::mem::take(&mut self.cur);
        let len = std::mem::replace(&mut self.cur_len, 0);
        let mut len = len;
        let first = std::mem::replace(&mut self.first_line, false);
        if first && self.mode != Mode::Pass && text.starts_with("\u{feff}".as_bytes()) {
            // A BOM at the start of the stream is not part of the first
            // line (clients skip it): drop it before parsing. Unless the line
            // was too long to hold (pass-through), it is all still in `text`
            // and has not gone out yet.
            text.drain(..3);
            len -= 3;
        }
        let blank = len == 0;
        self.last_held = false;
        match self.mode {
            Mode::Pass => {
                out.push(term);
                if blank {
                    self.mode = Mode::Undecided;
                } else if len <= PEEK && field(&text) == (&b"event"[..], &b"endpoint"[..]) {
                    // The event became an endpoint event after its data went
                    // out unchanged: end the stream before it is dispatched.
                    return Err(());
                }
            }
            Mode::Undecided => {
                if blank {
                    self.flush_held(out);
                    out.push(term);
                    return Ok(());
                }
                let (name, value) = field(&text);
                let is_event = name == b"event";
                let endpoint = is_event && value == b"endpoint";
                self.hold(text, term);
                if endpoint {
                    self.mode = Mode::Endpoint;
                } else if is_event {
                    self.flush_held(out);
                    self.mode = Mode::Pass;
                }
            }
            Mode::Endpoint => {
                if blank {
                    self.rewrite(out)?;
                    out.push(term);
                    self.mode = Mode::Undecided;
                    return Ok(());
                }
                let (name, value) = field(&text);
                let other_event = name == b"event" && value != b"endpoint";
                self.hold(text, term);
                if other_event {
                    self.flush_held(out);
                    self.mode = Mode::Pass;
                }
            }
        }
        Ok(())
    }

    fn hold(&mut self, text: Vec<u8>, term: u8) {
        self.held_bytes += text.len() + 1;
        self.held.push(Line {
            text,
            term: vec![term],
        });
        self.last_held = true;
    }

    /// Send the held endpoint event with its `data` rewritten.
    fn rewrite(&mut self, out: &mut Vec<u8>) -> Result<(), ()> {
        let held = std::mem::take(&mut self.held);
        self.held_bytes = 0;
        let data: Vec<&[u8]> = held
            .iter()
            .filter_map(|l| match field(&l.text) {
                (b"data", v) => Some(v),
                _ => None,
            })
            .collect();
        let new = if data.is_empty() {
            None
        } else {
            let joined = std::str::from_utf8(&data.join(&b'\n'))
                .map_err(|_| ())?
                .to_string();
            Some(rewrite_endpoint(&joined, &self.upstream, &self.prefix)?)
        };
        let mut wrote = false;
        for l in &held {
            if field(&l.text).0 == b"data" {
                if !wrote {
                    wrote = true;
                    out.extend_from_slice(b"data: ");
                    out.extend_from_slice(new.as_deref().unwrap_or("").as_bytes());
                    out.extend_from_slice(&l.term);
                }
                continue;
            }
            out.extend_from_slice(&l.text);
            out.extend_from_slice(&l.term);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn up() -> Url {
        Url::parse("http://up.example:9000/sse").unwrap()
    }

    /// Feeds `input` split at every pair of positions; the output must not
    /// depend on how the bytes were chunked.
    fn run_all_splits(input: &str) -> Result<String, String> {
        let whole = run(input, &[])?;
        let n = input.len();
        for a in 0..=n {
            for b in a..=n {
                let got = run(input, &[a, b]);
                assert_eq!(got, Ok(whole.clone()), "split at {a},{b}");
            }
        }
        Ok(whole)
    }

    /// `Err` holds what went out before the stream was stopped.
    fn run(input: &str, cuts: &[usize]) -> Result<String, String> {
        let mut rw = SseRewriter::new(up(), "/r/t".into());
        let mut out = Vec::new();
        let mut start = 0;
        for &c in cuts.iter().chain(std::iter::once(&input.len())) {
            let fed = rw.feed(&input.as_bytes()[start..c]);
            out.extend_from_slice(&fed.out);
            if fed.stop {
                return Err(String::from_utf8(out).unwrap());
            }
            start = c;
        }
        Ok(String::from_utf8(out).unwrap())
    }

    #[test]
    fn plain_events_pass_unchanged() {
        let s = "event: message\ndata: {\"a\":1}\n\n: comment\r\ndata: x\r\ndata: y\r\n\r\nid: 3\rdata: z\r\r";
        assert_eq!(run_all_splits(s).unwrap(), s);
    }

    #[test]
    fn endpoint_rewritten_with_any_line_endings() {
        let s =
            "id: 1\nevent: endpoint\ndata: /messages?session_id=a\n\nevent: message\ndata: m\n\n";
        assert_eq!(
            run_all_splits(s).unwrap(),
            "id: 1\nevent: endpoint\ndata: /r/t/messages?session_id=a\n\nevent: message\ndata: m\n\n"
        );
        let s = "data: http://up.example:9000/m\r\nevent:endpoint\r\n\r\n";
        assert_eq!(
            run_all_splits(s).unwrap(),
            "data: /r/t/m\r\nevent:endpoint\r\n\r\n"
        );
        let s = "event: endpoint\rdata: m\r\r";
        assert_eq!(
            run_all_splits(s).unwrap(),
            "event: endpoint\rdata: /r/t/m\r\r"
        );
    }

    #[test]
    fn endpoint_elsewhere_ends_the_stream() {
        assert!(run("event: endpoint\ndata: http://other.example/m\n\n", &[]).is_err());
        assert!(run("event: endpoint\ndata: http://up.example:9001/m\n\n", &[]).is_err());
        // Events before it still go out, nothing after it does, and a
        // stopped parser stays stopped.
        let s = "data: a\n\nevent: endpoint\ndata: http://other.example/m\n\ndata: b\n\n";
        assert_eq!(run(s, &[]), Err("data: a\n\n".into()));
        let mut rw = SseRewriter::new(up(), "/r/t".into());
        assert!(rw.feed(s.as_bytes()).stop);
        let fed = rw.feed(b"data: c\n\n");
        assert!(fed.stop && fed.out.is_empty());
    }

    #[test]
    fn event_type_changes_follow_the_last_event_field() {
        // Endpoint then message: an ordinary event, passed unchanged.
        let s = "event: endpoint\nevent: message\ndata: http://other.example/\n\n";
        assert_eq!(run_all_splits(s).unwrap(), s);
        // Message then endpoint: its data already went out unchanged, so
        // the stream ends before the event completes.
        let s = "event: message\ndata: http://other.example/\nevent: endpoint\n\n";
        let got = run(s, &[]);
        assert!(got.is_err());
    }

    #[test]
    fn an_endpoint_event_after_a_bom_is_rewritten() {
        let s = "\u{feff}event: endpoint\ndata: /m\n\n";
        assert_eq!(
            run_all_splits(s).unwrap(),
            "event: endpoint\ndata: /r/t/m\n\n"
        );
        // A BOM alone on the first line leaves a blank line.
        let s = "\u{feff}\ndata: x\n\n";
        assert_eq!(run(s, &[]).unwrap(), "\ndata: x\n\n");
    }

    #[test]
    fn long_undecided_events_are_not_held_forever() {
        let big = "x".repeat(MAX_HELD + 10);
        let s = format!("data: {big}\n\n");
        let mut rw = SseRewriter::new(up(), "/r/t".into());
        let mut out = Vec::new();
        for c in s.as_bytes().chunks(4096) {
            let fed = rw.feed(c);
            assert!(!fed.stop);
            out.extend_from_slice(&fed.out);
        }
        assert_eq!(out, s.as_bytes());
    }
}
