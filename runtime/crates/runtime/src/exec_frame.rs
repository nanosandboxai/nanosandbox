//! Restartable decoder for the exec channel's length-prefixed frames.
//!
//! Bytes are pushed in as they arrive from the socket; complete frames are
//! taken out. A read that stops part-way through a frame (timeout, short
//! read) never loses bytes: the partial frame waits in the buffer for the
//! rest. The guest-supplied length is checked against [`MAX_FRAME_LEN`]
//! before anything is allocated for the body.

/// Largest frame either side accepts (matches the guest agent's own cap).
pub const MAX_FRAME_LEN: usize = 64 * 1024 * 1024;

/// A frame header announced a body larger than [`MAX_FRAME_LEN`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct FrameTooLarge(pub usize);

impl std::fmt::Display for FrameTooLarge {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "frame too large: {} bytes (max {})",
            self.0, MAX_FRAME_LEN
        )
    }
}

/// Accumulates socket bytes and yields complete frame bodies.
#[derive(Debug, Default)]
pub(crate) struct FrameReader {
    buf: Vec<u8>,
    /// Start of unconsumed data in `buf` (avoids shifting on every frame).
    pos: usize,
}

impl FrameReader {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    /// Append bytes read from the socket.
    pub(crate) fn push(&mut self, bytes: &[u8]) {
        if self.pos > 0 && self.pos == self.buf.len() {
            self.buf.clear();
            self.pos = 0;
        }
        self.buf.extend_from_slice(bytes);
    }

    /// True when no partial frame is buffered.
    pub(crate) fn is_empty(&self) -> bool {
        self.pos == self.buf.len()
    }

    /// Take the next complete frame body, if one is buffered.
    pub(crate) fn next_frame(&mut self) -> Result<Option<Vec<u8>>, FrameTooLarge> {
        let avail = &self.buf[self.pos..];
        if avail.len() < 4 {
            return Ok(None);
        }
        let len = u32::from_le_bytes([avail[0], avail[1], avail[2], avail[3]]) as usize;
        if len > MAX_FRAME_LEN {
            return Err(FrameTooLarge(len));
        }
        if avail.len() < 4 + len {
            return Ok(None);
        }
        let body = avail[4..4 + len].to_vec();
        self.pos += 4 + len;
        if self.pos == self.buf.len() {
            self.buf.clear();
            self.pos = 0;
        } else if self.pos > 64 * 1024 {
            self.buf.drain(..self.pos);
            self.pos = 0;
        }
        Ok(Some(body))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(body: &[u8]) -> Vec<u8> {
        let mut v = (body.len() as u32).to_le_bytes().to_vec();
        v.extend_from_slice(body);
        v
    }

    #[test]
    fn two_frames_in_one_push() {
        let mut r = FrameReader::new();
        let mut bytes = frame(b"one");
        bytes.extend(frame(b"two"));
        r.push(&bytes);
        assert_eq!(r.next_frame().unwrap().unwrap(), b"one");
        assert_eq!(r.next_frame().unwrap().unwrap(), b"two");
        assert_eq!(r.next_frame().unwrap(), None);
        assert!(r.is_empty());
    }

    #[test]
    fn one_frame_across_three_pushes() {
        let mut r = FrameReader::new();
        let bytes = frame(b"hello world");
        r.push(&bytes[..2]);
        assert_eq!(r.next_frame().unwrap(), None);
        r.push(&bytes[2..7]);
        assert_eq!(r.next_frame().unwrap(), None);
        assert!(!r.is_empty());
        r.push(&bytes[7..]);
        assert_eq!(r.next_frame().unwrap().unwrap(), b"hello world");
        assert!(r.is_empty());
    }

    #[test]
    fn empty_body_frame() {
        let mut r = FrameReader::new();
        r.push(&frame(b""));
        assert_eq!(r.next_frame().unwrap().unwrap(), b"");
    }

    #[test]
    fn too_large_is_detected_from_header_alone() {
        let mut r = FrameReader::new();
        r.push(&u32::MAX.to_le_bytes());
        assert_eq!(r.next_frame(), Err(FrameTooLarge(u32::MAX as usize)));
    }

    #[test]
    fn max_len_is_accepted_as_header() {
        let mut r = FrameReader::new();
        r.push(&(MAX_FRAME_LEN as u32).to_le_bytes());
        assert_eq!(r.next_frame(), Ok(None));
    }

    #[test]
    fn many_small_frames_compact_buffer() {
        let mut r = FrameReader::new();
        let mut bytes = Vec::new();
        for i in 0..50_000u32 {
            bytes.extend(frame(&i.to_le_bytes()));
        }
        // Leave a trailing partial frame so the buffer never fully drains.
        bytes.extend_from_slice(&[9, 0]);
        r.push(&bytes);
        for i in 0..50_000u32 {
            assert_eq!(r.next_frame().unwrap().unwrap(), i.to_le_bytes());
        }
        assert_eq!(r.next_frame().unwrap(), None);
        assert!(!r.is_empty());
        assert!(r.buf.len() < 64 * 1024 + 16, "buffer was compacted");
    }
}
