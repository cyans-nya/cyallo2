//! The padded source buffer: the only way to hand input to the lexer.

use crate::error::SourceError;

/// Lanes in one SIMD vector. Every scanner loads `u8x16`.
pub const LANES: usize = 16;

/// Zero bytes after the real end. One full vector, so a load that starts
/// at any real offset (up to and including the end) stays inside the buffer.
/// A block-comment scan also loads at `+1`, which still fits because it
/// only starts at offsets strictly before the end.
pub const PADDING: usize = LANES;

/// Longest source the lexer accepts: offsets are `u32`.
pub const MAX_SOURCE_LEN: usize = u32::MAX as usize;

/// Source bytes followed by [`PADDING`] zero bytes.
///
/// The padding is a type-level guarantee: there is no other constructor, so
/// every scanner may load whole vectors near the end without extra checks.
#[derive(Clone, Debug)]
pub struct SourceBuffer {
    /// Real bytes, then `PADDING` zeros.
    bytes: Vec<u8>,
    /// Length of the real bytes.
    len: usize,
}

impl SourceBuffer {
    /// Copies or takes the bytes and appends the padding.
    ///
    /// Fails if the source is longer than [`MAX_SOURCE_LEN`].
    pub fn new(source: impl Into<Vec<u8>>) -> Result<Self, SourceError> {
        let mut bytes: Vec<u8> = source.into();
        let len = bytes.len();
        if len > MAX_SOURCE_LEN {
            return Err(SourceError::TooLarge { len });
        }
        bytes.resize(len + PADDING, 0);
        Ok(Self { bytes, len })
    }

    /// Length of the real source, without padding.
    pub fn len(&self) -> usize {
        self.len
    }

    /// True if the source has no bytes.
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// The real source bytes.
    pub fn bytes(&self) -> &[u8] {
        &self.bytes[..self.len]
    }

    /// The source followed by its [`PADDING`] zero bytes.
    pub fn padded(&self) -> &[u8] {
        &self.bytes
    }
}
