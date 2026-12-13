//! CRC-16/CCITT-FALSE (`contracts/specs/pedal-protocol.md`, section 3.1).
//!
//! Polynomial `0x1021`, initial value `0xFFFF`, no reflection, final XOR `0x0000`. The check
//! value for the ASCII string `123456789` is [`CHECK`]. On the wire the CRC is stored low byte
//! first; that is the job of [`crate::frame`], not of this module.

/// Value of the CRC over the ASCII string `123456789`.
pub const CHECK: u16 = 0x29B1;

/// CRC of the empty input (the initial value).
pub const INIT: u16 = 0xFFFF;

const POLY: u16 = 0x1021;

/// Byte-wise lookup table, built at compile time from the bit-wise definition.
const TABLE: [u16; 256] = build_table();

const fn build_table() -> [u16; 256] {
    let mut table = [0u16; 256];
    let mut byte = 0usize;
    while byte < 256 {
        // `byte < 256`, so the cast keeps every bit.
        let mut reg = (byte as u16) << 8;
        let mut bit = 0;
        while bit < 8 {
            reg = if reg & 0x8000 != 0 {
                (reg << 1) ^ POLY
            } else {
                reg << 1
            };
            bit += 1;
        }
        table[byte] = reg;
        byte += 1;
    }
    table
}

/// CRC-16/CCITT-FALSE of `data`.
#[must_use]
pub fn crc16(data: &[u8]) -> u16 {
    Crc16::new().update(data).finish()
}

/// Incremental CRC-16/CCITT-FALSE, for data that arrives in pieces.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Crc16 {
    reg: u16,
}

impl Crc16 {
    /// A CRC over no bytes yet.
    #[must_use]
    pub const fn new() -> Self {
        Self { reg: INIT }
    }

    /// Adds `data` to the CRC.
    #[must_use]
    pub fn update(mut self, data: &[u8]) -> Self {
        for &b in data {
            let index = usize::from((self.reg >> 8) as u8 ^ b);
            self.reg = (self.reg << 8) ^ TABLE[index];
        }
        self
    }

    /// The CRC of every byte added so far.
    #[must_use]
    pub const fn finish(self) -> u16 {
        self.reg
    }
}

impl Default for Crc16 {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The bit-wise reference algorithm of the specification, written independently of the
    /// table.
    fn bitwise(data: &[u8]) -> u16 {
        let mut reg: u16 = 0xFFFF;
        for &b in data {
            reg ^= u16::from(b) << 8;
            for _ in 0..8 {
                reg = if reg & 0x8000 != 0 {
                    (reg << 1) ^ 0x1021
                } else {
                    reg << 1
                };
            }
        }
        reg
    }

    #[test]
    fn check_value_and_empty_input() {
        assert_eq!(crc16(b"123456789"), CHECK);
        assert_eq!(bitwise(b"123456789"), CHECK);
        assert_eq!(crc16(&[]), INIT);
    }

    #[test]
    fn table_matches_bitwise_definition_and_pieces_compose() {
        let data: Vec<u8> = (0..=255u8).chain((0..=255u8).rev()).collect();
        for len in 0..data.len() {
            assert_eq!(crc16(&data[..len]), bitwise(&data[..len]), "length {len}");
        }
        for split in 0..data.len() {
            let (a, b) = data.split_at(split);
            assert_eq!(Crc16::new().update(a).update(b).finish(), crc16(&data));
        }
    }
}
