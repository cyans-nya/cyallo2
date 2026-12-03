//! Reading bytecode back, instruction by instruction: for the verifier,
//! the disassembler and tests. The interpreter decodes inline instead.

use std::fmt;

use crate::encode::Width;
use crate::op::{EXTENDED, Op};

/// The most operands an instruction has.
pub const MAX_OPERANDS: usize = 3;

/// One decoded instruction.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Insn {
    /// Where it starts, its prefix included.
    pub offset: usize,
    /// How wide its operands are.
    pub width: Width,
    /// Its opcode.
    pub op: Op,
    /// Its operands, sign-extended where its kinds are signed.
    pub operands: [i64; MAX_OPERANDS],
    /// Its size in bytes.
    pub size: usize,
}

impl Insn {
    /// The operand in slot `slot`.
    pub fn operand(&self, slot: usize) -> i64 {
        self.operands[slot]
    }

    /// Where a jump in slot `slot` goes.
    pub fn target(&self, slot: usize) -> i64 {
        i64::try_from(self.offset).unwrap_or(i64::MAX) + self.operands[slot]
    }
}

/// What makes bytes not an instruction.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DecodeError {
    /// The byte names no opcode.
    BadOpcode {
        /// The byte.
        byte: u8,
    },
    /// An opcode beyond the first byte; none are defined yet.
    Extended,
    /// The code ends inside the instruction.
    Truncated,
}

impl fmt::Display for DecodeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::BadOpcode { byte } => write!(f, "byte {byte:#04x} is no opcode"),
            Self::Extended => f.write_str("no extended opcode is defined"),
            Self::Truncated => f.write_str("the code ends inside an instruction"),
        }
    }
}

/// Decodes the instruction at `offset`.
pub fn decode(code: &[u8], offset: usize) -> Result<Insn, DecodeError> {
    let first = *code.get(offset).ok_or(DecodeError::Truncated)?;
    let (width, at) = match Width::of_prefix(first) {
        Some(width) => (width, offset + 1),
        None => (Width::Narrow, offset),
    };
    let byte = *code.get(at).ok_or(DecodeError::Truncated)?;
    if byte == EXTENDED {
        return Err(DecodeError::Extended);
    }
    let op = Op::from_byte(byte).ok_or(DecodeError::BadOpcode { byte })?;
    let kinds = op.operands();
    let mut operands = [0; MAX_OPERANDS];
    let mut pos = at + 1;
    for (slot, kind) in kinds.iter().enumerate() {
        let raw = code
            .get(pos..pos + width.bytes())
            .ok_or(DecodeError::Truncated)?;
        operands[slot] = read(raw, kind.signed());
        pos += width.bytes();
    }
    Ok(Insn {
        offset,
        width,
        op,
        operands,
        size: pos - offset,
    })
}

/// A little-endian operand of 1, 2 or 4 bytes.
fn read(raw: &[u8], signed: bool) -> i64 {
    match (raw, signed) {
        (&[b], false) => i64::from(b),
        (&[b], true) => i64::from(b as i8),
        (&[a, b], false) => i64::from(u16::from_le_bytes([a, b])),
        (&[a, b], true) => i64::from(i16::from_le_bytes([a, b])),
        (&[a, b, c, d], false) => i64::from(u32::from_le_bytes([a, b, c, d])),
        (&[a, b, c, d], true) => i64::from(i32::from_le_bytes([a, b, c, d])),
        _ => 0,
    }
}

/// Every instruction of `code`, in order, until the end or a problem.
pub fn instructions(code: &[u8]) -> impl Iterator<Item = Result<Insn, DecodeError>> + '_ {
    let mut offset = 0;
    let mut failed = false;
    std::iter::from_fn(move || {
        if failed || offset >= code.len() {
            return None;
        }
        let insn = decode(code, offset);
        match insn {
            Ok(i) => offset += i.size,
            Err(_) => failed = true,
        }
        Some(insn)
    })
}
