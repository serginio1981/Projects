//! Binary WebSocket frames, runtime to viewer (`specs/ws-protocol.md`, section 8).
//!
//! A frame is a 24-byte little-endian header followed by the payload:
//!
//! | Offset | Size | Field | Type |
//! |---|---|---|---|
//! | 0 | 4 | `magic` | ASCII `SPK1` |
//! | 4 | 2 | `msg_type` | u16 (1 = `PARTICLE_POSITIONS`, 2 = `SURFACE_TOPOLOGY`) |
//! | 6 | 2 | `flags` | u16, 0 in v1 |
//! | 8 | 8 | `tick` | u64, below 2^53 |
//! | 16 | 4 | `count` | u32 |
//! | 20 | 4 | `version` | u32, surface topology version |
//!
//! Decoding applies the nine checks of the contract in their order ([`CHECK_ORDER`]).

use thiserror::Error;

use crate::MAX_SAFE_INTEGER;

/// First four bytes of every frame.
pub const MAGIC: [u8; 4] = *b"SPK1";

/// Size of the header in bytes.
pub const HEADER_LEN: usize = 24;

/// `msg_type` of a `PARTICLE_POSITIONS` frame.
pub const MSG_PARTICLE_POSITIONS: u16 = 1;

/// `msg_type` of a `SURFACE_TOPOLOGY` frame.
pub const MSG_SURFACE_TOPOLOGY: u16 = 2;

/// Reasons of the client-side validation, in the order the checks are applied
/// (`check_order` of `vectors/ws-binary-frames.json`).
pub const CHECK_ORDER: [&str; 9] = [
    "truncated_header",
    "bad_magic",
    "nonzero_flags",
    "unknown_msg_type",
    "length_mismatch",
    "count_not_multiple_of_3",
    "non_finite_position",
    "count_mismatch",
    "index_out_of_range",
];

/// The fixed header of a frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FrameHeader {
    /// Frame type.
    pub msg_type: u16,
    /// Reserved, 0 in v1.
    pub flags: u16,
    /// Fixed step the payload belongs to.
    pub tick: u64,
    /// Number of payload elements.
    pub count: u32,
    /// Surface topology version.
    pub version: u32,
}

impl FrameHeader {
    /// Writes the 24 header bytes.
    #[must_use]
    pub fn to_bytes(&self) -> [u8; HEADER_LEN] {
        let mut out = [0u8; HEADER_LEN];
        out[0..4].copy_from_slice(&MAGIC);
        out[4..6].copy_from_slice(&self.msg_type.to_le_bytes());
        out[6..8].copy_from_slice(&self.flags.to_le_bytes());
        out[8..16].copy_from_slice(&self.tick.to_le_bytes());
        out[16..20].copy_from_slice(&self.count.to_le_bytes());
        out[20..24].copy_from_slice(&self.version.to_le_bytes());
        out
    }

    /// Reads a header: checks 1 (`truncated_header`) and 2 (`bad_magic`) only.
    pub fn parse(frame: &[u8]) -> Result<FrameHeader, BinaryFrameError> {
        let Some(header) = frame.first_chunk::<HEADER_LEN>() else {
            return Err(BinaryFrameError::TruncatedHeader { len: frame.len() });
        };
        if header[0..4] != MAGIC {
            return Err(BinaryFrameError::BadMagic);
        }
        let u16_at = |at: usize| u16::from_le_bytes([header[at], header[at + 1]]);
        let u32_at = |at: usize| {
            u32::from_le_bytes([header[at], header[at + 1], header[at + 2], header[at + 3]])
        };
        let mut tick = [0u8; 8];
        tick.copy_from_slice(&header[8..16]);
        Ok(FrameHeader {
            msg_type: u16_at(4),
            flags: u16_at(6),
            tick: u64::from_le_bytes(tick),
            count: u32_at(16),
            version: u32_at(20),
        })
    }
}

/// A decoded binary frame.
#[derive(Debug, Clone, PartialEq)]
pub enum BinaryFrame {
    /// Position of every particle, metres, case frame.
    ParticlePositions {
        /// Fixed step the positions belong to.
        tick: u64,
        /// Topology version these positions are valid for.
        version: u32,
        /// One `[x, y, z]` per particle.
        positions: Vec<[f32; 3]>,
    },
    /// Triangles of the extracted surface: three particle indices per triangle,
    /// counter-clockwise seen from outside.
    SurfaceTopology {
        /// Fixed step at which this topology becomes current.
        tick: u64,
        /// Version this frame defines.
        version: u32,
        /// Particle indices; the length is a multiple of 3.
        indices: Vec<u32>,
    },
}

impl BinaryFrame {
    /// `msg_type` of the frame.
    #[must_use]
    pub const fn msg_type(&self) -> u16 {
        match self {
            BinaryFrame::ParticlePositions { .. } => MSG_PARTICLE_POSITIONS,
            BinaryFrame::SurfaceTopology { .. } => MSG_SURFACE_TOPOLOGY,
        }
    }

    /// Fixed step of the frame.
    #[must_use]
    pub const fn tick(&self) -> u64 {
        match self {
            BinaryFrame::ParticlePositions { tick, .. }
            | BinaryFrame::SurfaceTopology { tick, .. } => *tick,
        }
    }

    /// Surface topology version of the frame.
    #[must_use]
    pub const fn version(&self) -> u32 {
        match self {
            BinaryFrame::ParticlePositions { version, .. }
            | BinaryFrame::SurfaceTopology { version, .. } => *version,
        }
    }

    /// Serialises the frame.
    pub fn encode(&self) -> Result<Vec<u8>, EncodeError> {
        match self {
            BinaryFrame::ParticlePositions {
                tick,
                version,
                positions,
            } => encode_particle_positions(*tick, *version, positions),
            BinaryFrame::SurfaceTopology {
                tick,
                version,
                indices,
            } => encode_surface_topology(*tick, *version, indices),
        }
    }

    /// Checks 8 and 9, which need `scene_state.sim.particle_count`. A viewer that received
    /// the frame before its first `scene_state` applies them with this method once it knows
    /// the particle count.
    pub fn check_against(&self, particle_count: u32) -> Result<(), BinaryFrameError> {
        match self {
            BinaryFrame::ParticlePositions { positions, .. } => {
                if positions.len() as u64 == u64::from(particle_count) {
                    Ok(())
                } else {
                    Err(BinaryFrameError::CountMismatch {
                        count: positions.len() as u64,
                        particle_count,
                    })
                }
            }
            BinaryFrame::SurfaceTopology { indices, .. } => {
                match indices.iter().find(|index| **index >= particle_count) {
                    Some(&index) => Err(BinaryFrameError::IndexOutOfRange {
                        index,
                        particle_count,
                    }),
                    None => Ok(()),
                }
            }
        }
    }
}

/// Why a frame cannot be built.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum EncodeError {
    /// `tick` is 2^53 or more.
    #[error("tick {0} does not fit in 53 bits")]
    TickTooLarge(u64),
    /// More elements than a u32 `count` can express.
    #[error("{0} elements do not fit in a u32 count")]
    TooManyElements(usize),
    /// A triangle list whose length is not a multiple of 3.
    #[error("{0} indices are not a whole number of triangles")]
    IndexCountNotMultipleOf3(usize),
    /// A position with a NaN or infinite component.
    #[error("position {0} is not finite")]
    NonFinitePosition(usize),
}

fn header_for(
    msg_type: u16,
    tick: u64,
    version: u32,
    elements: usize,
) -> Result<FrameHeader, EncodeError> {
    if tick > MAX_SAFE_INTEGER {
        return Err(EncodeError::TickTooLarge(tick));
    }
    let count = u32::try_from(elements).map_err(|_| EncodeError::TooManyElements(elements))?;
    Ok(FrameHeader {
        msg_type,
        flags: 0,
        tick,
        count,
        version,
    })
}

/// Appends a `PARTICLE_POSITIONS` frame to `out` (which is not cleared), so a caller in the
/// real-time loop can reuse one buffer. Nothing is appended on error.
pub fn encode_particle_positions_into(
    out: &mut Vec<u8>,
    tick: u64,
    version: u32,
    positions: &[[f32; 3]],
) -> Result<(), EncodeError> {
    let header = header_for(MSG_PARTICLE_POSITIONS, tick, version, positions.len())?;
    if let Some(bad) = positions
        .iter()
        .position(|p| p.iter().any(|c| !c.is_finite()))
    {
        return Err(EncodeError::NonFinitePosition(bad));
    }
    // `count` fits in u32, so 12 * count fits in u64; on 32-bit targets `reserve` reports
    // a capacity overflow by itself.
    out.reserve(HEADER_LEN + positions.len() * 12);
    out.extend_from_slice(&header.to_bytes());
    for position in positions {
        for component in position {
            out.extend_from_slice(&component.to_le_bytes());
        }
    }
    Ok(())
}

/// Builds a `PARTICLE_POSITIONS` frame.
pub fn encode_particle_positions(
    tick: u64,
    version: u32,
    positions: &[[f32; 3]],
) -> Result<Vec<u8>, EncodeError> {
    let mut out = Vec::new();
    encode_particle_positions_into(&mut out, tick, version, positions)?;
    Ok(out)
}

/// Appends a `SURFACE_TOPOLOGY` frame to `out` (which is not cleared). Nothing is appended on
/// error.
pub fn encode_surface_topology_into(
    out: &mut Vec<u8>,
    tick: u64,
    version: u32,
    indices: &[u32],
) -> Result<(), EncodeError> {
    let header = header_for(MSG_SURFACE_TOPOLOGY, tick, version, indices.len())?;
    if !indices.len().is_multiple_of(3) {
        return Err(EncodeError::IndexCountNotMultipleOf3(indices.len()));
    }
    out.reserve(HEADER_LEN + indices.len() * 4);
    out.extend_from_slice(&header.to_bytes());
    for index in indices {
        out.extend_from_slice(&index.to_le_bytes());
    }
    Ok(())
}

/// Builds a `SURFACE_TOPOLOGY` frame.
pub fn encode_surface_topology(
    tick: u64,
    version: u32,
    indices: &[u32],
) -> Result<Vec<u8>, EncodeError> {
    let mut out = Vec::new();
    encode_surface_topology_into(&mut out, tick, version, indices)?;
    Ok(out)
}

/// Why a received frame is discarded. [`BinaryFrameError::reason`] gives the contract name.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum BinaryFrameError {
    /// Fewer than 24 bytes.
    #[error("frame of {len} bytes is shorter than the 24-byte header")]
    TruncatedHeader {
        /// Length received.
        len: usize,
    },
    /// The first four bytes are not `SPK1`.
    #[error("the frame does not start with SPK1")]
    BadMagic,
    /// `flags` is not 0.
    #[error("flags are {flags:#06x}, expected 0")]
    NonzeroFlags {
        /// Value received.
        flags: u16,
    },
    /// The payload size does not match `count`.
    #[error("payload of {actual} bytes, but count needs {expected}")]
    LengthMismatch {
        /// Payload bytes that `count` requires.
        expected: u64,
        /// Payload bytes received.
        actual: u64,
    },
    /// A triangle list whose `count` is not a multiple of 3.
    #[error("count {count} is not a multiple of 3")]
    CountNotMultipleOf3 {
        /// Value received.
        count: u32,
    },
    /// A position with a NaN or infinite component.
    #[error("position {index} is not finite")]
    NonFinitePosition {
        /// Index of the first offending particle.
        index: u32,
    },
    /// The number of positions differs from the particle count of the scene.
    #[error("{count} positions for a scene of {particle_count} particles")]
    CountMismatch {
        /// Positions in the frame.
        count: u64,
        /// Particles of the scene.
        particle_count: u32,
    },
    /// A triangle refers to a particle that does not exist.
    #[error("index {index} with {particle_count} particles")]
    IndexOutOfRange {
        /// First offending index.
        index: u32,
        /// Particles of the scene.
        particle_count: u32,
    },
}

impl BinaryFrameError {
    /// The reason name used by the contract and its vectors.
    #[must_use]
    pub const fn reason(&self) -> &'static str {
        match self {
            BinaryFrameError::TruncatedHeader { .. } => "truncated_header",
            BinaryFrameError::BadMagic => "bad_magic",
            BinaryFrameError::NonzeroFlags { .. } => "nonzero_flags",
            BinaryFrameError::LengthMismatch { .. } => "length_mismatch",
            BinaryFrameError::CountNotMultipleOf3 { .. } => "count_not_multiple_of_3",
            BinaryFrameError::NonFinitePosition { .. } => "non_finite_position",
            BinaryFrameError::CountMismatch { .. } => "count_mismatch",
            BinaryFrameError::IndexOutOfRange { .. } => "index_out_of_range",
        }
    }
}

/// Outcome of decoding a frame that is not discarded.
#[derive(Debug, Clone, PartialEq)]
pub enum Decoded {
    /// A frame to use.
    Frame(BinaryFrame),
    /// A frame of a type this version does not know: ignored without counting an error
    /// (`unknown_msg_type`), for forward compatibility.
    Ignored {
        /// The unknown type.
        msg_type: u16,
    },
}

/// Decodes and validates a frame.
///
/// `particle_count` is `sim.particle_count` of the last `scene_state` received on the
/// connection. With `None` (no `scene_state` yet) checks 8 and 9 are skipped; apply them later
/// with [`BinaryFrame::check_against`]. The `tick` is not validated, as the contract says.
pub fn decode(frame: &[u8], particle_count: Option<u32>) -> Result<Decoded, BinaryFrameError> {
    // Checks 1 and 2.
    let header = FrameHeader::parse(frame)?;
    // Check 3.
    if header.flags != 0 {
        return Err(BinaryFrameError::NonzeroFlags {
            flags: header.flags,
        });
    }
    // Check 4.
    let element_size: u64 = match header.msg_type {
        MSG_PARTICLE_POSITIONS => 12,
        MSG_SURFACE_TOPOLOGY => 4,
        other => return Ok(Decoded::Ignored { msg_type: other }),
    };
    // Check 5. The product cannot overflow: count < 2^32 and the element size is at most 12.
    let payload = &frame[HEADER_LEN..];
    let expected = u64::from(header.count) * element_size;
    if payload.len() as u64 != expected {
        return Err(BinaryFrameError::LengthMismatch {
            expected,
            actual: payload.len() as u64,
        });
    }
    // From here on the element count is bounded by the bytes actually received.
    let decoded = if header.msg_type == MSG_SURFACE_TOPOLOGY {
        // Check 6.
        if header.count % 3 != 0 {
            return Err(BinaryFrameError::CountNotMultipleOf3 {
                count: header.count,
            });
        }
        let indices: Vec<u32> = payload
            .chunks_exact(4)
            .map(|c| u32::from_le_bytes([c[0], c[1], c[2], c[3]]))
            .collect();
        BinaryFrame::SurfaceTopology {
            tick: header.tick,
            version: header.version,
            indices,
        }
    } else {
        let mut positions = Vec::with_capacity(payload.len() / 12);
        for (index, chunk) in payload.chunks_exact(12).enumerate() {
            let component = |at: usize| {
                f32::from_le_bytes([chunk[at], chunk[at + 1], chunk[at + 2], chunk[at + 3]])
            };
            let position = [component(0), component(4), component(8)];
            // Check 7.
            if position.iter().any(|c| !c.is_finite()) {
                return Err(BinaryFrameError::NonFinitePosition {
                    // `index` is below `count`, which is a u32.
                    index: u32::try_from(index).unwrap_or(u32::MAX),
                });
            }
            positions.push(position);
        }
        BinaryFrame::ParticlePositions {
            tick: header.tick,
            version: header.version,
            positions,
        }
    };
    // Checks 8 and 9.
    if let Some(particle_count) = particle_count {
        decoded.check_against(particle_count)?;
    }
    Ok(Decoded::Frame(decoded))
}

#[cfg(test)]
mod tests {
    use super::*;
    use rand::{Rng, SeedableRng};
    use rand_chacha::ChaCha8Rng;

    fn frame_of(decoded: Decoded) -> BinaryFrame {
        match decoded {
            Decoded::Frame(frame) => frame,
            Decoded::Ignored { msg_type } => panic!("frame of type {msg_type} was ignored"),
        }
    }

    #[test]
    fn header_layout() {
        let header = FrameHeader {
            msg_type: 2,
            flags: 0,
            tick: 0x0102_0304_0506_0708,
            count: 0x0A0B_0C0D,
            version: 0x1122_3344,
        };
        let bytes = header.to_bytes();
        assert_eq!(
            bytes,
            [
                b'S', b'P', b'K', b'1', 2, 0, 0, 0, 8, 7, 6, 5, 4, 3, 2, 1, 0x0D, 0x0C, 0x0B, 0x0A,
                0x44, 0x33, 0x22, 0x11
            ]
        );
        assert_eq!(FrameHeader::parse(&bytes).unwrap(), header);
        assert_eq!(
            FrameHeader::parse(&bytes[..23]),
            Err(BinaryFrameError::TruncatedHeader { len: 23 })
        );
    }

    #[test]
    fn random_frames_round_trip() {
        let mut rng = ChaCha8Rng::seed_from_u64(2024);
        for _ in 0..200 {
            let tick = rng.gen_range(0..=MAX_SAFE_INTEGER);
            let version: u32 = rng.gen();
            let particles = rng.gen_range(0..40usize);
            let positions: Vec<[f32; 3]> = (0..particles)
                .map(|_| {
                    [
                        rng.gen_range(-1.0f32..1.0),
                        rng.gen_range(-1.0f32..1.0),
                        rng.gen_range(-1.0f32..1.0),
                    ]
                })
                .collect();
            let bytes = encode_particle_positions(tick, version, &positions).unwrap();
            assert_eq!(bytes.len(), HEADER_LEN + 12 * particles);
            let frame = frame_of(decode(&bytes, Some(particles as u32)).unwrap());
            assert_eq!(
                frame,
                BinaryFrame::ParticlePositions {
                    tick,
                    version,
                    positions
                }
            );
            assert_eq!(frame.encode().unwrap(), bytes);

            let triangles = rng.gen_range(0..30usize);
            let indices: Vec<u32> = (0..triangles * 3)
                .map(|_| rng.gen_range(0..particles.max(1) as u32))
                .collect();
            let bytes = encode_surface_topology(tick, version, &indices).unwrap();
            assert_eq!(bytes.len(), HEADER_LEN + 4 * indices.len());
            let frame = frame_of(decode(&bytes, Some(particles.max(1) as u32)).unwrap());
            assert_eq!(
                (frame.tick(), frame.version(), frame.msg_type()),
                (tick, version, 2)
            );
            assert_eq!(
                frame,
                BinaryFrame::SurfaceTopology {
                    tick,
                    version,
                    indices
                }
            );
            assert_eq!(frame.encode().unwrap(), bytes);
        }
    }

    #[test]
    fn encoder_refuses_what_the_decoder_would_discard() {
        assert_eq!(
            encode_particle_positions(1 << 53, 0, &[]),
            Err(EncodeError::TickTooLarge(1 << 53))
        );
        assert_eq!(
            encode_particle_positions(0, 0, &[[0.0; 3], [0.0, f32::NAN, 0.0]]),
            Err(EncodeError::NonFinitePosition(1))
        );
        assert_eq!(
            encode_particle_positions(0, 0, &[[f32::NEG_INFINITY, 0.0, 0.0]]),
            Err(EncodeError::NonFinitePosition(0))
        );
        assert_eq!(
            encode_surface_topology(0, 0, &[0, 1, 2, 3]),
            Err(EncodeError::IndexCountNotMultipleOf3(4))
        );
        assert_eq!(
            encode_surface_topology((1 << 53) + 5, 0, &[]),
            Err(EncodeError::TickTooLarge((1 << 53) + 5))
        );
        // Nothing is appended when encoding fails.
        let mut buffer = vec![9u8];
        assert!(encode_surface_topology_into(&mut buffer, 0, 0, &[1]).is_err());
        assert!(encode_particle_positions_into(&mut buffer, 0, 0, &[[f32::NAN; 3]]).is_err());
        assert_eq!(buffer, [9]);
        // The `_into` variants append.
        encode_surface_topology_into(&mut buffer, 0, 0, &[]).unwrap();
        assert_eq!(buffer.len(), 1 + HEADER_LEN);
    }

    #[test]
    fn checks_are_applied_in_contract_order() {
        // A frame that breaks several rules reports the first one in the order of the contract.
        let mut bytes = encode_surface_topology(1, 0, &[0, 1, 9]).unwrap();
        // index_out_of_range only.
        assert_eq!(
            decode(&bytes, Some(4)).unwrap_err().reason(),
            "index_out_of_range"
        );
        // Without context the same frame is accepted.
        assert!(decode(&bytes, None).is_ok());
        // count 4 with 16 payload bytes: multiple-of-3 comes before the index check.
        bytes[16] = 4;
        bytes.extend_from_slice(&7u32.to_le_bytes());
        assert_eq!(
            decode(&bytes, Some(4)).unwrap_err().reason(),
            "count_not_multiple_of_3"
        );
        // Remove one byte: length comes before multiple-of-3.
        bytes.pop();
        assert_eq!(
            decode(&bytes, Some(4)).unwrap_err().reason(),
            "length_mismatch"
        );
        // Unknown type: ignored before the length is even looked at.
        bytes[4] = 9;
        assert_eq!(
            decode(&bytes, Some(4)).unwrap(),
            Decoded::Ignored { msg_type: 9 }
        );
        // Flags come before the type.
        bytes[6] = 1;
        assert_eq!(
            decode(&bytes, Some(4)).unwrap_err().reason(),
            "nonzero_flags"
        );
        // Magic comes before the flags.
        bytes[3] = b'2';
        assert_eq!(decode(&bytes, Some(4)).unwrap_err().reason(), "bad_magic");
        // Truncation comes first.
        assert_eq!(
            decode(&bytes[..10], Some(4)).unwrap_err().reason(),
            "truncated_header"
        );

        // Positions: non-finite comes before the particle count.
        let mut bytes = encode_particle_positions(1, 0, &[[0.0; 3], [0.0; 3]]).unwrap();
        assert_eq!(
            decode(&bytes, Some(3)).unwrap_err().reason(),
            "count_mismatch"
        );
        bytes[HEADER_LEN + 12..HEADER_LEN + 16].copy_from_slice(&f32::INFINITY.to_le_bytes());
        assert_eq!(
            decode(&bytes, Some(3)),
            Err(BinaryFrameError::NonFinitePosition { index: 1 })
        );
    }

    #[test]
    fn hostile_count_does_not_allocate() {
        // count = u32::MAX with an empty payload: rejected by the length check, before any
        // allocation proportional to count.
        let header = FrameHeader {
            msg_type: MSG_PARTICLE_POSITIONS,
            flags: 0,
            tick: 0,
            count: u32::MAX,
            version: 0,
        };
        assert_eq!(
            decode(&header.to_bytes(), None),
            Err(BinaryFrameError::LengthMismatch {
                expected: 12 * u64::from(u32::MAX),
                actual: 0
            })
        );
    }

    #[test]
    fn deferred_context_checks() {
        let positions = frame_of(
            decode(
                &encode_particle_positions(3, 1, &[[0.0; 3]; 4]).unwrap(),
                None,
            )
            .unwrap(),
        );
        assert!(positions.check_against(4).is_ok());
        assert_eq!(
            positions.check_against(5),
            Err(BinaryFrameError::CountMismatch {
                count: 4,
                particle_count: 5
            })
        );
        let topology =
            frame_of(decode(&encode_surface_topology(3, 1, &[0, 1, 4]).unwrap(), None).unwrap());
        assert!(topology.check_against(5).is_ok());
        assert_eq!(
            topology.check_against(4),
            Err(BinaryFrameError::IndexOutOfRange {
                index: 4,
                particle_count: 4
            })
        );
    }

    #[test]
    fn every_reason_is_in_the_check_order() {
        let errors = [
            BinaryFrameError::TruncatedHeader { len: 0 },
            BinaryFrameError::BadMagic,
            BinaryFrameError::NonzeroFlags { flags: 1 },
            BinaryFrameError::LengthMismatch {
                expected: 1,
                actual: 0,
            },
            BinaryFrameError::CountNotMultipleOf3 { count: 1 },
            BinaryFrameError::NonFinitePosition { index: 0 },
            BinaryFrameError::CountMismatch {
                count: 1,
                particle_count: 2,
            },
            BinaryFrameError::IndexOutOfRange {
                index: 2,
                particle_count: 2,
            },
        ];
        let mut reasons: Vec<&str> = errors.iter().map(BinaryFrameError::reason).collect();
        // `unknown_msg_type` is not an error: it is `Decoded::Ignored`.
        reasons.insert(3, "unknown_msg_type");
        assert_eq!(reasons, CHECK_ORDER);
    }
}
