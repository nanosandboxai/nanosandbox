//! Incremental UTF-8 decoding across chunk boundaries (epic #288, TTY-6 #294).
//!
//! Output from a PTY or pipe arrives in arbitrary byte chunks, so a multi-byte
//! character is regularly split between two reads. Decoding each chunk with
//! `String::from_utf8_lossy` turns both halves into `U+FFFD`. [`Utf8Carry`]
//! holds back an incomplete trailing sequence (at most 3 bytes) and prepends
//! it to the next chunk, so text survives any split. Bytes that are invalid
//! UTF-8 (not merely incomplete) still become `U+FFFD`, without affecting
//! their neighbours.

/// Stateful UTF-8 decoder that carries an incomplete trailing sequence over to
/// the next chunk.
#[derive(Debug, Default, Clone)]
pub struct Utf8Carry {
    pending: Vec<u8>,
}

impl Utf8Carry {
    /// A decoder with nothing carried over.
    pub fn new() -> Self {
        Self::default()
    }

    /// Bytes currently held back (an incomplete sequence, at most 3 bytes).
    pub fn pending(&self) -> &[u8] {
        &self.pending
    }

    /// Decode `chunk`, returning every complete character. An incomplete
    /// sequence at the end is kept for the next call.
    pub fn decode(&mut self, chunk: &[u8]) -> String {
        let mut buf = std::mem::take(&mut self.pending);
        buf.extend_from_slice(chunk);
        let mut out = String::with_capacity(buf.len());
        let mut rest: &[u8] = &buf;
        loop {
            match std::str::from_utf8(rest) {
                Ok(s) => {
                    out.push_str(s);
                    break;
                }
                Err(e) => {
                    let valid = e.valid_up_to();
                    out.push_str(
                        std::str::from_utf8(&rest[..valid])
                            .expect("bytes up to valid_up_to are valid UTF-8"),
                    );
                    match e.error_len() {
                        // Invalid sequence: replace it and keep going.
                        Some(len) => {
                            out.push(char::REPLACEMENT_CHARACTER);
                            rest = &rest[valid + len..];
                        }
                        // Incomplete sequence at the end: carry it.
                        None => {
                            self.pending = rest[valid..].to_vec();
                            break;
                        }
                    }
                }
            }
        }
        out
    }

    /// Flush at end of stream: a dangling incomplete sequence becomes `U+FFFD`.
    pub fn finish(self) -> String {
        if self.pending.is_empty() {
            String::new()
        } else {
            String::from_utf8_lossy(&self.pending).into_owned()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn split_everywhere(text: &str) {
        let bytes = text.as_bytes();
        for cut in 0..=bytes.len() {
            let mut c = Utf8Carry::new();
            let mut out = c.decode(&bytes[..cut]);
            out.push_str(&c.decode(&bytes[cut..]));
            out.push_str(&c.finish());
            assert_eq!(out, text, "split at {cut}");
        }
    }

    #[test]
    fn utf8_carry_emoji_split_every_offset() {
        split_everywhere("a😀b🎉c");
    }

    #[test]
    fn utf8_carry_cjk_split_every_offset() {
        split_everywhere("漢字かなé");
    }

    #[test]
    fn utf8_carry_byte_by_byte() {
        let text = "✓ done — 😀";
        let mut c = Utf8Carry::new();
        let mut out = String::new();
        for b in text.as_bytes() {
            out.push_str(&c.decode(std::slice::from_ref(b)));
        }
        assert_eq!(out, text);
        assert!(c.pending().is_empty());
    }

    #[test]
    fn utf8_carry_invalid_bytes_keep_neighbors() {
        let mut c = Utf8Carry::new();
        let out = c.decode(b"ab\xffcd\xc3");
        assert_eq!(out, "ab\u{FFFD}cd");
        assert_eq!(c.pending(), b"\xc3");
        assert_eq!(c.decode(b"\xa9!"), "é!");
    }

    #[test]
    fn utf8_carry_finish_flushes_dangling_bytes() {
        let mut c = Utf8Carry::new();
        assert_eq!(c.decode(b"x\xe2\x9c"), "x");
        assert_eq!(c.finish(), "\u{FFFD}");
    }
}
