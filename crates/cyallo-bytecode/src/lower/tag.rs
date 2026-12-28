//! Where an enum's value says which variant it is, and the only code that
//! reads or writes it (Q61, step a).
//!
//! Every enum has a tag today: its variant's position, in its first
//! register, and first in memory. An enum that keeps its variant in a
//! value its payload can't be will answer here instead, so nothing else
//! may assume where a tag is.

use super::cty::{CTy, Types};
use super::layout::{Scalar, TAG};
use super::place::{Loc, imm, load_scalar, store_scalar};
use crate::encode::{Arg, Assembler};
use crate::op::Op;

/// Where an enum's tag is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Tag {
    /// Its register, from the value's first.
    pub register: u32,
    /// Its byte, from the value's start in memory.
    pub offset: u64,
    /// How it is held.
    pub scalar: Scalar,
}

impl Types<'_> {
    /// Where a value of the enum type `_ty` keeps its tag: the same place
    /// for every enum, until one can do without.
    pub fn tag(&self, _ty: &CTy) -> Tag {
        Tag {
            register: 0,
            offset: 0,
            scalar: TAG,
        }
    }
}

impl Tag {
    /// `dst = the position of the variant the value at `at` is`.
    pub(super) fn load(self, asm: &mut Assembler, dst: u32, at: &Loc) {
        match *at {
            Loc::Regs(first) => {
                let tag = first + self.register;
                if tag != dst {
                    asm.emit(Op::MoveReg, &[Arg::Reg(dst), Arg::Reg(tag)]);
                }
            }
            Loc::Mem { ptr, offset } => {
                load_scalar(asm, dst, ptr, offset + imm(self.offset), self.scalar);
            }
        }
    }

    /// Makes the value in registers from `first` variant `index`. Its
    /// payload is written apart.
    pub(super) fn set_registers(self, asm: &mut Assembler, first: u32, index: u32) {
        asm.load(first + self.register, u64::from(index));
    }

    /// Makes the value in memory at `ptr + offset` variant `index`, with
    /// `temp` a free register. Its payload is written apart.
    pub(super) fn set_memory(
        self,
        asm: &mut Assembler,
        ptr: u32,
        offset: i64,
        index: u32,
        temp: u32,
    ) {
        asm.load(temp, u64::from(index));
        store_scalar(asm, temp, ptr, offset + imm(self.offset), self.scalar);
    }
}
