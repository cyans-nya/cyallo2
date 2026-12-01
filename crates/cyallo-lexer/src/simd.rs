//! Scan helpers: "find the next interesting byte" with `u8x16`.
//!
//! Each helper loads 16 bytes, compares, ORs the comparisons, turns the
//! result into a bitmask and takes `trailing_zeros`. The padding of
//! [`SourceBuffer`] lets every load run past the real end; a match at or
//! past the end is discarded by clamping to `len`.
//!
//! Wider vectors can be added later by changing [`LANES`] and these
//! helpers only.

use std::simd::cmp::{SimdPartialEq, SimdPartialOrd};
use std::simd::u8x16;

use crate::source::{LANES, SourceBuffer};

/// Bytes with this bit set are part of a multi-byte UTF-8 character.
pub const HIGH_BIT: u8 = 0x80;

/// Setting this bit folds an ASCII upper-case letter onto its lower case.
const ASCII_CASE_BIT: u8 = 0x20;

/// Loads one vector at `at`. Needs `at + LANES <= padded.len()`, which the
/// padding guarantees for any `at` up to the real length.
fn load(padded: &[u8], at: usize) -> u8x16 {
    u8x16::from_slice(&padded[at..at + LANES])
}

/// The shared loop: `hits` returns a bitmask of lanes that stop the scan.
/// Returns the first stopping offset at or after `from`, or `len`.
fn find_first(src: &SourceBuffer, from: usize, hits: impl Fn(&[u8], usize) -> u64) -> usize {
    let len = src.len();
    let padded = src.padded();
    let mut at = from;
    while at < len {
        let mask = hits(padded, at);
        if mask != 0 {
            return (at + mask.trailing_zeros() as usize).min(len);
        }
        at += LANES;
    }
    len
}

/// Whitespace for the lexer: space, tab, newline, carriage return.
pub const fn is_whitespace(b: u8) -> bool {
    matches!(b, b' ' | b'\t' | b'\n' | b'\r')
}

/// Lanes that are whitespace.
fn whitespace_lanes(v: u8x16) -> u64 {
    let space = v.simd_eq(u8x16::splat(b' '));
    let tab = v.simd_eq(u8x16::splat(b'\t'));
    let newline = v.simd_eq(u8x16::splat(b'\n'));
    let cr = v.simd_eq(u8x16::splat(b'\r'));
    (space | tab | newline | cr).to_bitmask()
}

/// End of the whitespace run that starts at `from` (`from` itself if the
/// byte there is not whitespace). Requires `from <= src.len()`.
///
/// Whitespace between tokens is usually zero or one byte, so those cases
/// skip the vector setup.
pub fn skip_whitespace(src: &SourceBuffer, from: usize) -> usize {
    let padded = src.padded();
    if !is_whitespace(padded[from]) {
        return from;
    }
    if !is_whitespace(padded[from + 1]) {
        return from + 1;
    }
    find_first(src, from + 2, |p, at| {
        !whitespace_lanes(load(p, at)) & LANE_MASK
    })
}

/// All 16 lane bits.
const LANE_MASK: u64 = (1 << LANES) - 1;

/// Scalar test for a byte in an identifier run: `[A-Za-z0-9_]` or any
/// byte with the high bit set.
pub const fn is_ident_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_' || b >= HIGH_BIT
}

/// Lanes that are identifier bytes.
fn ident_lanes(v: u8x16) -> u64 {
    let lower = v | u8x16::splat(ASCII_CASE_BIT);
    let letter = lower.simd_ge(u8x16::splat(b'a')) & lower.simd_le(u8x16::splat(b'z'));
    let digit = v.simd_ge(u8x16::splat(b'0')) & v.simd_le(u8x16::splat(b'9'));
    let underscore = v.simd_eq(u8x16::splat(b'_'));
    let high = v.simd_ge(u8x16::splat(HIGH_BIT));
    (letter | digit | underscore | high).to_bitmask()
}

/// Result of [`ident_run`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct IdentRun {
    /// Offset one past the last identifier byte.
    pub end: usize,
    /// True if any byte of the run has the high bit set. Such a run needs
    /// the slow Unicode check.
    pub non_ascii: bool,
}

/// The identifier run starting at `from`. Requires `from <= src.len()`.
///
/// ASCII letters, digits, `_` and every byte `>= 0x80` belong to the run
/// (pierre's high-bit trick), so a boundary never falls inside a UTF-8
/// character.
pub fn ident_run(src: &SourceBuffer, from: usize) -> IdentRun {
    let len = src.len();
    let padded = src.padded();
    let mut at = from;
    let mut non_ascii = false;
    while at < len {
        let v = load(padded, at);
        let stop = !ident_lanes(v) & LANE_MASK;
        let high = v.simd_ge(u8x16::splat(HIGH_BIT)).to_bitmask();
        if stop != 0 {
            let run = stop.trailing_zeros();
            // Only lanes before the stop belong to the run.
            non_ascii |= high & ((1 << run) - 1) != 0;
            return IdentRun {
                end: (at + run as usize).min(len),
                non_ascii,
            };
        }
        non_ascii |= high != 0;
        at += LANES;
    }
    IdentRun {
        end: len,
        non_ascii,
    }
}

/// Offset of the first `\n` at or after `from`, or `len`.
pub fn find_line_end(src: &SourceBuffer, from: usize) -> usize {
    find_first(src, from, |p, at| {
        load(p, at).simd_eq(u8x16::splat(b'\n')).to_bitmask()
    })
}

/// Offset of the first block-comment delimiter at or after `from`, or `len`.
///
/// Finds `*/`; with `NESTED` it also finds `/*`. The pair is matched with
/// two loads, at `at` and `at + 1`, ANDed lane by lane, so a pair that
/// straddles a vector boundary is still found. The caller looks at the two
/// bytes to tell the delimiters apart.
pub fn find_block_delimiter<const NESTED: bool>(src: &SourceBuffer, from: usize) -> usize {
    let star = u8x16::splat(b'*');
    let slash = u8x16::splat(b'/');
    find_first(src, from, |p, at| {
        let first = load(p, at);
        let second = load(p, at + 1);
        let close = first.simd_eq(star) & second.simd_eq(slash);
        if NESTED {
            let open = first.simd_eq(slash) & second.simd_eq(star);
            (close | open).to_bitmask()
        } else {
            close.to_bitmask()
        }
    })
}

/// Offset of the first byte that ends a plain run of string body, or `len`.
///
/// Always stops at `"`. With `ESCAPES` it also stops at `\`, and with
/// `LINE_BREAK` at `\n` and `\r`. The const generics select the byte set at
/// compile time, so the loop has no extra branch.
pub fn find_string_special<const ESCAPES: bool, const LINE_BREAK: bool>(
    src: &SourceBuffer,
    from: usize,
) -> usize {
    let quote = u8x16::splat(b'"');
    let backslash = u8x16::splat(b'\\');
    let newline = u8x16::splat(b'\n');
    let carriage_return = u8x16::splat(b'\r');
    find_first(src, from, |p, at| {
        let v = load(p, at);
        let mut hits = v.simd_eq(quote);
        if ESCAPES {
            hits |= v.simd_eq(backslash);
        }
        if LINE_BREAK {
            hits |= v.simd_eq(newline) | v.simd_eq(carriage_return);
        }
        hits.to_bitmask()
    })
}

/// Offset of the first carriage return at or after `from`, or `len`.
pub fn find_carriage_return(src: &SourceBuffer, from: usize) -> usize {
    let carriage_return = u8x16::splat(b'\r');
    find_first(src, from, |p, at| {
        load(p, at).simd_eq(carriage_return).to_bitmask()
    })
}
