//! `string`'s native routines (Q60.11): `core/string.ya`'s conversions, `+`
//! and `==`.
//!
//! A `gc string` is the address of its text, which is UTF-8 in a run of
//! bytes on the `gc` heap: the run's header holds the length, so the
//! pointer is one word, as any `gc` pointer. Nothing writes to the text
//! once the routine that made it returns, and no reference into it is
//! given out, so the representation can change.

use cyallo_air::prim::Prim;
use cyallo_mir::MirAlloc;

use super::Unlowered;
use super::cty::CTy;
use super::gc::Block;
use super::owned::{NO_BLOCK, Native};
use crate::encode::Arg;
use crate::module::GC_COUNT;
use crate::op::Op;

/// True if `ty` is `string`.
pub(super) fn is_string(ty: &CTy) -> bool {
    matches!(ty, CTy::Prim(Prim::String))
}

impl<A: MirAlloc> Native<'_, '_, A> {
    /// `dst` = a new `string` of `len` bytes, to be written. What the
    /// parameters point to stays alive, as they are traced.
    fn new_string(&mut self, dst: u32, len: u32) -> Result<(), Unlowered> {
        let types = self.types();
        let units = CTy::Prim(Prim::U8);
        let ty = self.driver.gc_types.index(types, Block::Run, &units)?;
        let none = self.temp();
        self.asm.load(none, 0);
        self.asm.emit(
            Op::GcResize,
            &[
                Arg::Reg(dst),
                Arg::Reg(none),
                Arg::Imm(i64::from(ty)),
                Arg::Reg(len),
            ],
        );
        Ok(())
    }

    /// `memory[dst..dst + len] = memory[src..src + len]`.
    fn copy_bytes(&mut self, dst: u32, src: u32, len: u32) {
        self.asm
            .emit(Op::MemCopyN, &[Arg::Reg(dst), Arg::Reg(src), Arg::Reg(len)]);
    }

    /// `string::from_utf8(text)`.
    pub(super) fn string_from_utf8(&mut self) -> Result<(), Unlowered> {
        let text = self.param(0)?;
        let len = text + 1;
        self.new_string(0, len)?;
        self.copy_bytes(0, text, len);
        Ok(())
    }

    /// `s.to_utf8()`: a `Vec(u8)` that holds exactly the text.
    pub(super) fn string_to_utf8(&mut self) -> Result<(), Unlowered> {
        let string = self.param(0)?;
        let (text, len, none) = (self.temp(), self.temp(), self.temp());
        let (empty, end) = (self.asm.label(), self.asm.label());
        self.load_word(len, string, GC_COUNT);
        self.branch_if_zero(len, empty);
        self.asm.load(none, 0);
        self.asm.emit(
            Op::HeapResize,
            &[Arg::Reg(text), Arg::Reg(none), Arg::Reg(len)],
        );
        self.copy_bytes(text, string, len);
        self.asm.emit(Op::Br, &[Arg::Target(end)]);
        self.asm.bind(empty);
        self.asm.load(text, NO_BLOCK);
        self.asm.bind(end);
        for (word, from) in (0u32..).zip([text, len, len]) {
            self.asm
                .emit(Op::MoveReg, &[Arg::Reg(word), Arg::Reg(from)]);
        }
        Ok(())
    }

    /// `s.is_empty()`.
    pub(super) fn string_is_empty(&mut self) -> Result<(), Unlowered> {
        let string = self.param(0)?;
        let (len, zero) = (self.temp(), self.temp());
        self.load_word(len, string, GC_COUNT);
        self.asm.load(zero, 0);
        self.asm
            .emit(Op::CmpEq, &[Arg::Reg(0), Arg::Reg(len), Arg::Reg(zero)]);
        Ok(())
    }

    /// `a + b`: a new `string` of both texts.
    pub(super) fn string_add(&mut self) -> Result<(), Unlowered> {
        let (a, b) = (self.param(0)?, self.param(1)?);
        let (a_len, b_len) = (self.temp(), self.temp());
        let (len, rest) = (self.temp(), self.temp());
        self.load_word(a_len, a, GC_COUNT);
        self.load_word(b_len, b, GC_COUNT);
        self.asm.emit(
            Op::MathAddU64,
            &[Arg::Reg(len), Arg::Reg(a_len), Arg::Reg(b_len)],
        );
        self.new_string(0, len)?;
        self.copy_bytes(0, a, a_len);
        self.asm.emit(
            Op::AddrStep,
            &[Arg::Reg(rest), Arg::Reg(0), Arg::Reg(a_len), Arg::Imm(1)],
        );
        self.copy_bytes(rest, b, b_len);
        Ok(())
    }

    /// `a == b`: whether both texts are the same.
    pub(super) fn string_eq(&mut self) -> Result<(), Unlowered> {
        let (a, b) = (self.param(0)?, self.param(1)?);
        let (a_text, b_text) = (self.temp(), self.temp());
        let (a_len, b_len) = (self.temp(), self.temp());
        let (same, end) = (self.temp(), self.asm.label());
        self.load_word(a_text, a, 0);
        self.load_word(b_text, b, 0);
        self.load_word(a_len, a_text, GC_COUNT);
        self.load_word(b_len, b_text, GC_COUNT);
        self.asm.emit(
            Op::CmpEq,
            &[Arg::Reg(same), Arg::Reg(a_len), Arg::Reg(b_len)],
        );
        self.asm.emit(Op::MoveReg, &[Arg::Reg(0), Arg::Reg(same)]);
        self.branch_if_zero(same, end);
        self.asm.emit(
            Op::MemEq,
            &[
                Arg::Reg(0),
                Arg::Reg(a_text),
                Arg::Reg(b_text),
                Arg::Reg(a_len),
            ],
        );
        self.asm.bind(end);
        Ok(())
    }
}
