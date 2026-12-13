//! Reassembly of frames from a byte stream cut at arbitrary points
//! (`contracts/specs/pedal-protocol.md`, section 3.3).
//!
//! - Bytes are accumulated up to a delimiter `0x00`; what was accumulated is one encoded frame.
//! - An empty encoded frame (repeated or leading delimiters) is ignored and not counted.
//! - At most [`MAX_ENCODED_LEN`] bytes are kept between delimiters. Beyond that the decoder
//!   drops what it holds, keeps dropping until the next delimiter and reports **one**
//!   `overflow` when that delimiter arrives, however long the run was. Exactly 32 bytes are
//!   classified by their content.
//! - Bytes after the last delimiter are an unfinished frame: nothing is reported for them.
//!
//! The memory of a decoder is a fixed array of [`MAX_ENCODED_LEN`] bytes: a stream without
//! delimiters cannot make it grow.

use std::marker::PhantomData;

use crate::frame::{Frame, FrameError, Message, DELIMITER, MAX_ENCODED_LEN};

/// What one delimiter produced.
pub type Decoded<M> = Result<Frame<M>, FrameError>;

/// Incremental decoder for one direction of the link ([`crate::frame::NodeMessage`] on the
/// host, [`crate::frame::HostMessage`] on the node).
#[derive(Clone)]
pub struct StreamDecoder<M> {
    buf: [u8; MAX_ENCODED_LEN],
    len: usize,
    /// Length of the run being discarded (0: not discarding). Saturating.
    overflow_len: usize,
    _direction: PhantomData<fn() -> M>,
}

impl<M> std::fmt::Debug for StreamDecoder<M> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StreamDecoder")
            .field("pending", &&self.buf[..self.len])
            .field("overflow_len", &self.overflow_len)
            .finish()
    }
}

impl<M: Message> Default for StreamDecoder<M> {
    fn default() -> Self {
        Self::new()
    }
}

impl<M: Message> StreamDecoder<M> {
    /// A decoder that has seen nothing.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            buf: [0; MAX_ENCODED_LEN],
            len: 0,
            overflow_len: 0,
            _direction: PhantomData,
        }
    }

    /// Takes one byte. Returns the result of a frame when `byte` is a delimiter that closes a
    /// non-empty run, `None` otherwise.
    pub fn push(&mut self, byte: u8) -> Option<Decoded<M>> {
        if byte == DELIMITER {
            if self.overflow_len != 0 {
                let len = self.overflow_len;
                self.overflow_len = 0;
                return Some(Err(FrameError::Overflow { len }));
            }
            if self.len == 0 {
                return None;
            }
            let result = Frame::decode_encoded(&self.buf[..self.len]);
            self.len = 0;
            return Some(result);
        }
        if self.overflow_len != 0 {
            self.overflow_len = self.overflow_len.saturating_add(1);
        } else if self.len == MAX_ENCODED_LEN {
            // The 33rd byte: drop what is held, keep counting the run.
            self.len = 0;
            self.overflow_len = MAX_ENCODED_LEN + 1;
        } else {
            self.buf[self.len] = byte;
            self.len += 1;
        }
        None
    }

    /// Iterates over the results produced by `bytes`, in order. Bytes the iterator does not
    /// reach (because it was dropped early) are not consumed.
    pub fn feed<'a>(&'a mut self, bytes: &'a [u8]) -> Feed<'a, M> {
        Feed {
            decoder: self,
            bytes: bytes.iter(),
        }
    }

    /// Bytes held for the frame in progress (at most [`MAX_ENCODED_LEN`]).
    #[must_use]
    pub const fn pending_len(&self) -> usize {
        self.len
    }

    /// Whether the decoder is dropping an over-long run until the next delimiter.
    #[must_use]
    pub const fn is_discarding(&self) -> bool {
        self.overflow_len != 0
    }

    /// Forgets the frame in progress (for example after the transport was reopened).
    pub fn reset(&mut self) {
        self.len = 0;
        self.overflow_len = 0;
    }
}

/// Iterator returned by [`StreamDecoder::feed`].
#[derive(Debug)]
pub struct Feed<'a, M> {
    decoder: &'a mut StreamDecoder<M>,
    bytes: std::slice::Iter<'a, u8>,
}

impl<M: Message> Iterator for Feed<'_, M> {
    type Item = Decoded<M>;

    fn next(&mut self) -> Option<Self::Item> {
        for &b in self.bytes.by_ref() {
            if let Some(result) = self.decoder.push(b) {
                return Some(result);
            }
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::frame::{HostMessage, HostState, NodeMessage, RejectReason};

    #[test]
    fn overflow_is_reported_once_at_the_delimiter() {
        let mut d = StreamDecoder::<NodeMessage>::new();
        for i in 0..1000u32 {
            assert!(d.push(0x11).is_none());
            assert!(d.pending_len() <= MAX_ENCODED_LEN);
            assert_eq!(d.is_discarding(), i >= 32);
        }
        match d.push(0) {
            Some(Err(FrameError::Overflow { len })) => assert_eq!(len, 1000),
            other => panic!("{other:?}"),
        }
        assert!(
            d.push(0).is_none(),
            "empty frame after the overflow is ignored"
        );
        assert!(!d.is_discarding());
    }

    #[test]
    fn exactly_32_bytes_is_classified_by_content() {
        let mut d = StreamDecoder::<NodeMessage>::new();
        // A valid COBS block of 31 data bytes: decodes, then fails the CRC.
        let mut run = [0x11u8; 32];
        run[0] = 0x20;
        let mut out: Vec<_> = d.feed(&run).collect();
        out.extend(d.feed(&[0]));
        assert_eq!(out.len(), 1);
        assert_eq!(
            out[0].as_ref().map_err(FrameError::reason).unwrap_err(),
            RejectReason::CrcMismatch
        );
    }

    #[test]
    fn host_direction() {
        let wire =
            Frame::new(9, HostMessage::HostHeartbeat(HostState::SessionActive)).encode_wire();
        let mut d = StreamDecoder::<HostMessage>::new();
        let out: Vec<_> = d.feed(wire.as_bytes()).collect();
        assert_eq!(
            out,
            vec![Ok(Frame::new(
                9,
                HostMessage::HostHeartbeat(HostState::SessionActive)
            ))]
        );
    }
}
