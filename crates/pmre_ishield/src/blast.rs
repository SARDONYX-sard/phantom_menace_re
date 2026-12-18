//! Decompressor for the PKWARE Data Compression Library "implode" format.
//!
//! This follows the format as documented by Mark Adler's `blast.c` (zlib
//! contrib): a two-byte header (literal coding, dictionary size) followed by
//! a bit stream of literals and length/distance pairs, read least significant
//! bit first, with Huffman codes stored bit-inverted.

use std::fmt;
use std::io::{self, Write};

const MAX_BITS: usize = 13;
const END_OF_STREAM: usize = 519;
/// Output is buffered and flushed while keeping this much history.
const WINDOW: usize = 4096;
const FLUSH_AT: usize = 1 << 16;

#[derive(Debug)]
pub enum Error {
    Io(io::Error),
    /// Literal coding byte other than 0 or 1.
    BadLiteralFlag(u8),
    /// Dictionary size byte outside 4..=6.
    BadDictionary(u8),
    /// The bit stream ended before the end-of-stream code.
    UnexpectedEnd,
    /// A bit pattern that is not a valid Huffman code.
    BadCode,
    /// A match refers to data before the start of the output.
    DistanceTooFar,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(e) => write!(f, "I/O error: {e}"),
            Self::BadLiteralFlag(v) => write!(f, "invalid literal coding flag {v}"),
            Self::BadDictionary(v) => write!(f, "invalid dictionary size {v}"),
            Self::UnexpectedEnd => f.write_str("compressed data ended early"),
            Self::BadCode => f.write_str("invalid Huffman code"),
            Self::DistanceTooFar => f.write_str("match distance before start of output"),
        }
    }
}

impl std::error::Error for Error {}

impl From<io::Error> for Error {
    fn from(e: io::Error) -> Self {
        Self::Io(e)
    }
}

/// Compact code length tables: each byte is `(repeat - 1) << 4 | length`.
const LITERAL_LENGTHS: [u8; 98] = [
    11, 124, 8, 7, 28, 7, 188, 13, 76, 4, 10, 8, 12, 10, 12, 10, 8, 23, 8, 9, 7, 6, 7, 8, 7, 6, 55,
    8, 23, 24, 12, 11, 7, 9, 11, 12, 6, 7, 22, 5, 7, 24, 6, 11, 9, 6, 7, 22, 7, 11, 38, 7, 9, 8,
    25, 11, 8, 11, 9, 12, 8, 12, 5, 38, 5, 38, 5, 11, 7, 5, 6, 21, 6, 10, 53, 8, 7, 24, 10, 27, 44,
    253, 253, 253, 252, 252, 252, 13, 12, 45, 12, 45, 12, 61, 12, 45, 44, 173,
];
const LENGTH_LENGTHS: [u8; 6] = [2, 35, 36, 53, 38, 23];
const DISTANCE_LENGTHS: [u8; 7] = [2, 20, 53, 230, 247, 151, 248];

const LENGTH_BASE: [u16; 16] = [3, 2, 4, 5, 6, 7, 8, 9, 10, 12, 16, 24, 40, 72, 136, 264];
const LENGTH_EXTRA: [u8; 16] = [0, 0, 0, 0, 0, 0, 0, 0, 1, 2, 3, 4, 5, 6, 7, 8];

/// Canonical Huffman code: symbol counts per length and symbols in code order.
struct Huffman {
    count: [u16; MAX_BITS + 1],
    symbols: Vec<u16>,
}

impl Huffman {
    /// Builds the code from a compact length table. Returns the code and
    /// whether it is complete (every bit pattern decodes).
    fn from_compact(compact: &[u8]) -> (Self, bool) {
        let mut lengths = Vec::new();
        for &byte in compact {
            let repeat = usize::from(byte >> 4).saturating_add(1);
            lengths.extend(std::iter::repeat_n(byte & 15, repeat));
        }

        let mut count = [0u16; MAX_BITS + 1];
        for &len in &lengths {
            let slot = &mut count[usize::from(len)];
            *slot = slot.saturating_add(1);
        }
        // Kraft inequality: `left` counts unused codes at each length.
        let mut left: i32 = 1;
        for &n in &count[1..] {
            left = left.saturating_mul(2).saturating_sub(i32::from(n));
        }

        let mut offsets = [0u16; MAX_BITS + 2];
        for len in 1..=MAX_BITS {
            offsets[len.saturating_add(1)] = offsets[len].saturating_add(count[len]);
        }
        let mut symbols = vec![0u16; lengths.len()];
        for (symbol, &len) in lengths.iter().enumerate() {
            if len != 0 {
                let slot = &mut offsets[usize::from(len)];
                symbols[usize::from(*slot)] = u16::try_from(symbol).unwrap_or(u16::MAX);
                *slot = slot.saturating_add(1);
            }
        }
        (Self { count, symbols }, left == 0)
    }
}

struct Codes {
    literal: Huffman,
    length: Huffman,
    distance: Huffman,
}

impl Codes {
    fn new() -> Self {
        Self {
            literal: Huffman::from_compact(&LITERAL_LENGTHS).0,
            length: Huffman::from_compact(&LENGTH_LENGTHS).0,
            distance: Huffman::from_compact(&DISTANCE_LENGTHS).0,
        }
    }
}

struct BitReader<'a> {
    input: &'a [u8],
    pos: usize,
    buffer: u32,
    available: u32,
}

impl<'a> BitReader<'a> {
    fn new(input: &'a [u8]) -> Self {
        Self {
            input,
            pos: 0,
            buffer: 0,
            available: 0,
        }
    }

    fn bit(&mut self) -> Result<u32, Error> {
        if self.available == 0 {
            let byte = *self.input.get(self.pos).ok_or(Error::UnexpectedEnd)?;
            self.pos = self.pos.saturating_add(1);
            self.buffer = u32::from(byte);
            self.available = 8;
        }
        let bit = self.buffer & 1;
        self.buffer >>= 1;
        self.available = self.available.saturating_sub(1);
        Ok(bit)
    }

    fn bits(&mut self, count: u8) -> Result<u32, Error> {
        let mut value = 0u32;
        for shift in 0..count {
            value |= self.bit()? << shift;
        }
        Ok(value)
    }

    fn decode(&mut self, code: &Huffman) -> Result<u16, Error> {
        // Codes are stored inverted; walk the canonical code one bit at a time.
        // All values stay below 2^(MAX_BITS + 1), so wrapping never happens.
        let mut value: i32 = 0;
        let mut first: i32 = 0;
        let mut index: i32 = 0;
        for &count in &code.count[1..] {
            value |= i32::try_from(self.bit()? ^ 1).unwrap_or(0);
            let count = i32::from(count);
            if value.wrapping_sub(first) < count {
                let slot = usize::try_from(index.wrapping_add(value).wrapping_sub(first))
                    .map_err(|_| Error::BadCode)?;
                return code.symbols.get(slot).copied().ok_or(Error::BadCode);
            }
            index = index.wrapping_add(count);
            first = first.wrapping_add(count) << 1;
            value <<= 1;
        }
        Err(Error::BadCode)
    }
}

/// Sliding output window that flushes to a writer.
struct Output<W> {
    writer: W,
    buffer: Vec<u8>,
    total: u64,
}

impl<W: Write> Output<W> {
    fn push(&mut self, byte: u8) -> io::Result<()> {
        self.buffer.push(byte);
        self.total = self.total.saturating_add(1);
        if self.buffer.len() >= FLUSH_AT.saturating_add(WINDOW) {
            self.writer.write_all(&self.buffer[..FLUSH_AT])?;
            self.buffer.drain(..FLUSH_AT);
        }
        Ok(())
    }

    fn copy(&mut self, distance: usize, length: usize) -> Result<(), Error> {
        let produced = usize::try_from(self.total).unwrap_or(usize::MAX);
        if distance > produced || distance > self.buffer.len() {
            return Err(Error::DistanceTooFar);
        }
        for _ in 0..length {
            // The buffer only grows here, and a flush keeps at least
            // WINDOW >= max distance bytes, so this never fails after the check above.
            let at = self
                .buffer
                .len()
                .checked_sub(distance)
                .ok_or(Error::DistanceTooFar)?;
            let byte = self.buffer[at];
            self.push(byte)?;
        }
        Ok(())
    }

    fn finish(mut self) -> io::Result<u64> {
        self.writer.write_all(&self.buffer)?;
        self.writer.flush()?;
        Ok(self.total)
    }
}

/// Decompresses `input` into `writer`, returning the number of bytes written.
pub fn decompress(input: &[u8], mut writer: impl Write) -> Result<u64, Error> {
    // Not generic, so the decoder is compiled (and optimized) in this crate.
    decompress_dyn(input, &mut writer)
}

fn decompress_dyn(input: &[u8], writer: &mut dyn Write) -> Result<u64, Error> {
    let codes = Codes::new();
    let mut bits = BitReader::new(input);
    let literal_coded = match bits.bits(8)? {
        0 => false,
        1 => true,
        v => return Err(Error::BadLiteralFlag(u8::try_from(v).unwrap_or(u8::MAX))),
    };
    let dictionary = match bits.bits(8)? {
        v @ 4..=6 => u8::try_from(v).unwrap_or(6),
        v => return Err(Error::BadDictionary(u8::try_from(v).unwrap_or(u8::MAX))),
    };

    let mut out = Output {
        writer,
        buffer: Vec::with_capacity(FLUSH_AT.saturating_add(WINDOW)),
        total: 0,
    };
    loop {
        if bits.bit()? == 1 {
            let symbol = usize::from(bits.decode(&codes.length)?);
            let length = usize::from(LENGTH_BASE[symbol])
                .saturating_add(usize::try_from(bits.bits(LENGTH_EXTRA[symbol])?).unwrap_or(0));
            if length == END_OF_STREAM {
                break;
            }
            let low_bits = if length == 2 { 2 } else { dictionary };
            let high = u32::from(bits.decode(&codes.distance)?) << low_bits;
            let distance = high | bits.bits(low_bits)?;
            let distance = usize::try_from(distance)
                .unwrap_or(usize::MAX)
                .saturating_add(1);
            out.copy(distance, length)?;
        } else {
            let byte = if literal_coded {
                u8::try_from(bits.decode(&codes.literal)?).map_err(|_| Error::BadCode)?
            } else {
                u8::try_from(bits.bits(8)?).unwrap_or(0)
            };
            out.push(byte)?;
        }
    }
    Ok(out.finish()?)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(input: &[u8]) -> Result<Vec<u8>, Error> {
        let mut out = Vec::new();
        decompress(input, &mut out)?;
        Ok(out)
    }

    #[test]
    fn code_tables_are_complete() {
        for (table, symbols) in [
            (&LITERAL_LENGTHS[..], 256),
            (&LENGTH_LENGTHS[..], 16),
            (&DISTANCE_LENGTHS[..], 64),
        ] {
            let (code, complete) = Huffman::from_compact(table);
            assert!(complete, "incomplete code for {symbols} symbols");
            assert_eq!(code.symbols.len(), symbols);
        }
    }

    /// Test vector from the documentation of blast.c.
    #[test]
    fn reference_vector() {
        let out = run(&[0x00, 0x04, 0x82, 0x24, 0x25, 0x8f, 0x80, 0x7f]).unwrap();
        assert_eq!(out, b"AIAIAIAIAIAIA");
    }

    #[test]
    fn rejects_bad_header() {
        assert!(matches!(run(&[2, 4]), Err(Error::BadLiteralFlag(2))));
        assert!(matches!(run(&[0, 7]), Err(Error::BadDictionary(7))));
        assert!(matches!(run(&[0]), Err(Error::UnexpectedEnd)));
    }

    #[test]
    fn truncated_stream_errors() {
        let input = [0x00, 0x04, 0x82, 0x24, 0x25, 0x8f, 0x80, 0x7f];
        for len in 0..input.len() {
            assert!(run(&input[..len]).is_err());
        }
    }

    #[test]
    fn arbitrary_input_never_panics() {
        let mut state = 0x1234_5678u32;
        for _ in 0..2000 {
            let mut input = vec![0u8, 4];
            for _ in 0..64 {
                state ^= state << 13;
                state ^= state >> 17;
                state ^= state << 5;
                input.push(state.to_le_bytes()[0]);
            }
            let _ = run(&input);
        }
    }
}
