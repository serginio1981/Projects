//! COBS (Consistent Overhead Byte Stuffing), `contracts/specs/pedal-protocol.md`, section 3.2.
//!
//! The encoder writes only the canonical form (no trailing `01` after a final 254-byte
//! block). The decoder also accepts that non-canonical trailing `01`. Neither function
//! allocates: both write into a slice the caller provides. The frame delimiter `0x00` is not
//! part of the encoding; [`crate::frame`] and [`crate::stream`] add and remove it.

use thiserror::Error;

/// Why a COBS encoding could not be decoded, or a buffer was too small.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum CobsError {
    /// Nothing to decode (vector id `empty`).
    #[error("empty COBS input")]
    Empty,
    /// A `0x00` byte inside the encoding, at byte `offset` (vector id `zero_in_data`).
    #[error("zero byte inside a COBS encoding at offset {offset}")]
    ZeroInData {
        /// Offset of the zero byte in the encoded input.
        offset: usize,
    },
    /// The block that starts at `offset` announces more bytes than the input has left
    /// (vector id `truncated_block`).
    #[error("COBS block at offset {offset} announces more bytes than remain")]
    TruncatedBlock {
        /// Offset of the code byte of the incomplete block.
        offset: usize,
    },
    /// The output slice cannot hold the result (`needed` bytes would be required).
    #[error("output buffer too small: {needed} bytes needed")]
    OutputTooSmall {
        /// Bytes the full result needs.
        needed: usize,
    },
}

impl CobsError {
    /// The identifier used by `vectors/cobs.json` (`decode_errors[].error`), or
    /// `output_too_small`, which is not a property of the input.
    #[must_use]
    pub const fn id(self) -> &'static str {
        match self {
            CobsError::Empty => "empty",
            CobsError::ZeroInData { .. } => "zero_in_data",
            CobsError::TruncatedBlock { .. } => "truncated_block",
            CobsError::OutputTooSmall { .. } => "output_too_small",
        }
    }
}

/// Largest encoding of `len` input bytes: one code byte per started block of 254 bytes, at
/// least one.
#[must_use]
pub const fn max_encoded_len(len: usize) -> usize {
    len + len / 254 + 1
}

/// Exact length of the canonical encoding of `input`.
#[must_use]
pub fn encoded_len(input: &[u8]) -> usize {
    let mut len = 1usize;
    let mut code: u8 = 1;
    let mut open = true;
    for &b in input {
        if !open {
            len += 1;
            code = 1;
            open = true;
        }
        len += 1;
        if b == 0 {
            code = 1;
        } else {
            code += 1;
            if code == 0xFF {
                open = false;
            }
        }
    }
    len
}

/// Encodes `input` into `out` and returns the number of bytes written. The result contains no
/// `0x00` and has no delimiter.
///
/// # Errors
/// [`CobsError::OutputTooSmall`] when `out` is shorter than [`encoded_len`]`(input)` (checked
/// up front, so nothing partial is left to interpret).
pub fn encode(input: &[u8], out: &mut [u8]) -> Result<usize, CobsError> {
    let needed = encoded_len(input);
    if out.len() < needed {
        return Err(CobsError::OutputTooSmall { needed });
    }
    let mut code_at = 0usize;
    let mut code: u8 = 1;
    let mut o = 1usize;
    // Whether a block was opened (code byte reserved) and still has to be closed.
    let mut open = true;
    for &b in input {
        if !open {
            code_at = o;
            o += 1;
            code = 1;
            open = true;
        }
        if b == 0 {
            out[code_at] = code;
            code_at = o;
            o += 1;
            code = 1;
        } else {
            out[o] = b;
            o += 1;
            code += 1;
            if code == 0xFF {
                out[code_at] = code;
                // Canonical form: the next block is opened only if more input follows, so a
                // full block at the very end gets no trailing `01`.
                open = false;
            }
        }
    }
    if open {
        out[code_at] = code;
    }
    Ok(o)
}

/// Decodes the COBS encoding `input` (without delimiter) into `out` and returns the number of
/// bytes written.
///
/// Blocks are walked left to right and, within a block, the available bytes are examined
/// before checking whether some are missing: with several defects the error is the first one
/// in byte order (section 3.2 of the specification).
///
/// # Errors
/// [`CobsError::Empty`], [`CobsError::ZeroInData`], [`CobsError::TruncatedBlock`], or
/// [`CobsError::OutputTooSmall`] if the decoded bytes do not fit in `out`.
pub fn decode(input: &[u8], out: &mut [u8]) -> Result<usize, CobsError> {
    if input.is_empty() {
        return Err(CobsError::Empty);
    }
    let mut i = 0usize;
    let mut o = 0usize;
    while i < input.len() {
        let block_at = i;
        let code = input[i];
        if code == 0 {
            return Err(CobsError::ZeroInData { offset: i });
        }
        i += 1;
        for _ in 1..code {
            let Some(&b) = input.get(i) else {
                return Err(CobsError::TruncatedBlock { offset: block_at });
            };
            if b == 0 {
                return Err(CobsError::ZeroInData { offset: i });
            }
            push(out, &mut o, b)?;
            i += 1;
        }
        // A block shorter than 254 data bytes stood for a zero, unless it is the last one.
        if code != 0xFF && i < input.len() {
            push(out, &mut o, 0)?;
        }
    }
    Ok(o)
}

fn push(out: &mut [u8], o: &mut usize, b: u8) -> Result<(), CobsError> {
    match out.get_mut(*o) {
        Some(slot) => {
            *slot = b;
            *o += 1;
            Ok(())
        }
        None => Err(CobsError::OutputTooSmall { needed: *o + 1 }),
    }
}

/// Encodes into a new vector (convenience for tests and tools; the link itself uses
/// [`encode`] with fixed buffers).
#[must_use]
pub fn encode_to_vec(input: &[u8]) -> Vec<u8> {
    let mut out = vec![0u8; max_encoded_len(input.len())];
    // The buffer has the maximum size, so `encode` cannot fail.
    let n = encode(input, &mut out).unwrap_or(0);
    out.truncate(n);
    out
}

/// Decodes into a new vector (convenience for tests and tools).
///
/// # Errors
/// As [`decode`], except [`CobsError::OutputTooSmall`], which cannot happen.
pub fn decode_to_vec(input: &[u8]) -> Result<Vec<u8>, CobsError> {
    // A COBS encoding of n bytes decodes to at most n - 1 bytes.
    let mut out = vec![0u8; input.len()];
    let n = decode(input, &mut out)?;
    out.truncate(n);
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn small_cases() {
        assert_eq!(encode_to_vec(&[]), [0x01]);
        assert_eq!(encode_to_vec(&[0]), [0x01, 0x01]);
        assert_eq!(encode_to_vec(&[0x11, 0, 0x22]), [0x02, 0x11, 0x02, 0x22]);
        assert_eq!(decode_to_vec(&[0x01]).unwrap(), Vec::<u8>::new());
        assert_eq!(decode_to_vec(&[0x01, 0x01]).unwrap(), [0]);
        assert_eq!(decode_to_vec(&[]), Err(CobsError::Empty));
        assert_eq!(
            decode_to_vec(&[0x05, 0x11, 0x00]),
            Err(CobsError::ZeroInData { offset: 2 })
        );
        assert_eq!(
            decode_to_vec(&[0x02, 0x11, 0x04, 0x22]),
            Err(CobsError::TruncatedBlock { offset: 2 })
        );
    }

    #[test]
    fn output_too_small_is_reported_not_truncated() {
        let mut out = [0u8; 3];
        assert_eq!(
            encode(&[1, 2, 3], &mut out),
            Err(CobsError::OutputTooSmall { needed: 4 })
        );
        let mut out = [0u8; 1];
        assert_eq!(
            decode(&[0x03, 0x11, 0x22], &mut out),
            Err(CobsError::OutputTooSmall { needed: 2 })
        );
    }

    #[test]
    fn round_trip_of_every_length_around_block_boundaries() {
        for len in [0usize, 1, 2, 253, 254, 255, 256, 507, 508, 509, 762] {
            for zero_every in [0usize, 1, 3, 254, 255] {
                let data: Vec<u8> = (0..len)
                    .map(|i| {
                        if zero_every != 0 && i % zero_every == 0 {
                            0
                        } else {
                            (i % 251) as u8 + 1
                        }
                    })
                    .collect();
                let enc = encode_to_vec(&data);
                assert!(!enc.contains(&0), "len {len}");
                assert_eq!(enc.len(), encoded_len(&data), "len {len}");
                assert!(enc.len() <= max_encoded_len(len));
                assert_eq!(decode_to_vec(&enc).unwrap(), data, "len {len}");
            }
        }
    }
}
