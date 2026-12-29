//! Shadow mode's instructions (`docs/shadow_mode.md`): what lowering
//! emits so that the shadow interpreter can follow every borrow, move and
//! end of storage a body makes.
//!
//! Each is emitted from MIR, where the facts are, and says nothing the
//! borrow checker concluded: a reference is made (`shadow.borrow`, after
//! `Rvalue::Ref`), a value is moved out of (`shadow.move`, after an
//! `Operand::Move` was read and after a `Drop`), or storage ends
//! (`shadow.dead`, at `StorageDead`). Where a value lives, in registers or
//! in memory, picks the instruction.

use cyallo_air::prim::Prim;
use cyallo_mir::MirAlloc;
use cyallo_mir::mir::{LocalId, Operand, Place, Projection, Rvalue};

use super::Unlowered;
use super::body::BodyLowerer;
use super::cty::CTy;
use super::ops::to_u32;
use super::place::{At, Home, Loc, Regs, imm};
use crate::encode::Arg;
use crate::op::{BorrowMode, Op};

/// Calls `each` with every operand `rvalue` reads.
pub(super) fn each_operand<'r, A: MirAlloc>(
    rvalue: &'r Rvalue<A>,
    each: &mut impl FnMut(&'r Operand<A>),
) {
    match rvalue {
        Rvalue::Use(o)
        | Rvalue::Unary(_, o)
        | Rvalue::Cast { operand: o, .. }
        | Rvalue::ToDyn { operand: o, .. }
        | Rvalue::Alloc(_, o)
        | Rvalue::Specialize(o)
        | Rvalue::GetProp { object: o, .. }
        | Rvalue::DeleteProp { object: o, .. } => each(o),
        Rvalue::Binary(_, a, b) | Rvalue::Repeat(a, b) => {
            each(a);
            each(b);
        }
        Rvalue::Aggregate(_, operands) => operands.iter().for_each(each),
        Rvalue::Closure { captures, .. } => captures.iter().for_each(|c| each(&c.operand)),
        Rvalue::Ref { .. } | Rvalue::Discriminant(_) | Rvalue::Len(_) | Rvalue::GcRef { .. } => {}
    }
}

/// True if a write to `written` may touch what `moved` is: the same local,
/// and neither path goes into a part the other doesn't.
fn overlaps<A: MirAlloc>(moved: &Place<A>, written: &Place<A>) -> bool {
    moved.local == written.local
        && moved
            .projection
            .iter()
            .zip(&written.projection)
            .all(|(a, b)| match (a, b) {
                // Which element is only known when it runs.
                (Projection::Index(_), Projection::Index(_)) => true,
                _ => a == b,
            })
}

impl<A: MirAlloc> BodyLowerer<'_, '_, A> {
    /// True when lowering for shadow mode.
    pub(super) fn shadow(&self) -> bool {
        self.driver.shadow
    }

    /// After `dest = &place` (`at` is the place): `shadow.borrow`, or
    /// `shadow.borrow.n` for a run of items, tagging the reference
    /// `dest` holds.
    pub(super) fn shadow_borrow(
        &mut self,
        dest: &Regs,
        at: &At,
        mutable: bool,
        two_phase: bool,
    ) -> Result<(), Unlowered> {
        if !self.shadow() {
            return Ok(());
        }
        let mode = match (mutable, two_phase) {
            (false, _) => BorrowMode::Shared,
            (true, false) => BorrowMode::Mutable,
            (true, true) => BorrowMode::TwoPhase,
        };
        let types = self.types;
        let unit = match &at.ty {
            CTy::Slice(elem) => Some(types.mem(elem).map_err(Unlowered::Type)?.size),
            CTy::Prim(Prim::Utf8) => Some(1),
            CTy::Prim(Prim::Utf16) => Some(2),
            // An array seen as a slice: its elements, as many as it has.
            CTy::Array { .. } if dest.scalars.len() == 2 => {
                Some(types.array(&at.ty).map_err(Unlowered::Type)?.stride)
            }
            _ => None,
        };
        if let Some(stride) = unit {
            self.asm.emit(
                Op::ShadowBorrowN,
                &[
                    Arg::Reg(dest.first),
                    Arg::Reg(dest.first + 1),
                    Arg::Imm(imm(stride)),
                    Arg::Imm(mode.value()),
                ],
            );
            return Ok(());
        }
        // A trait object's size is its concrete type's, known only to its
        // vtable: the reference keeps the tag it was made from.
        if matches!(at.ty, CTy::Dyn(_)) {
            return Ok(());
        }
        let size = types.mem(&at.ty).map_err(Unlowered::Type)?.size;
        self.asm.emit(
            Op::ShadowBorrow,
            &[
                Arg::Reg(dest.first),
                Arg::Imm(imm(size)),
                Arg::Imm(mode.value()),
            ],
        );
        Ok(())
    }

    /// `shadow.move` for each operand that moves out of a place, but one
    /// `written` may overwrite: it holds a new value afterwards.
    pub(super) fn shadow_moves<'o>(
        &mut self,
        operands: impl IntoIterator<Item = &'o Operand<A>>,
        written: Option<&Place<A>>,
    ) -> Result<(), Unlowered>
    where
        A: 'o,
    {
        if !self.shadow() {
            return Ok(());
        }
        for operand in operands {
            let Operand::Move(place) = operand else {
                continue;
            };
            if written.is_some_and(|w| overlaps(place, w)) {
                continue;
            }
            self.shadow_moved(place)?;
        }
        Ok(())
    }

    /// `shadow.move` for the value at `place`, which was moved out of or
    /// dropped.
    pub(super) fn shadow_moved(&mut self, place: &Place<A>) -> Result<(), Unlowered> {
        let at = self.place(place)?;
        match at.loc {
            Loc::Regs(first) => {
                let count = self.types.layout(&at.ty).map_err(Unlowered::Type)?.len();
                if count > 0 {
                    self.asm.emit(
                        Op::ShadowMoveReg,
                        &[Arg::Reg(first), Arg::Imm(i64::from(to_u32(count)))],
                    );
                }
            }
            Loc::Mem { ptr, offset } => {
                let size = self.types.mem(&at.ty).map_err(Unlowered::Type)?.size;
                if size > 0 {
                    self.asm.emit(
                        Op::ShadowMove,
                        &[Arg::Reg(ptr), Arg::Imm(offset), Arg::Imm(imm(size))],
                    );
                }
            }
        }
        Ok(())
    }

    /// `shadow.dead` for the storage of `local`, which ended.
    pub(super) fn shadow_dead(&mut self, local: LocalId) -> Result<(), Unlowered> {
        if !self.shadow() || local == LocalId::RETURN {
            return Ok(());
        }
        let ty = self.tys[local.index()].clone();
        match self.homes[local.index()] {
            Home::Regs(first) => {
                let count = self.types.layout(&ty).map_err(Unlowered::Type)?.len();
                if count > 0 {
                    self.asm.emit(
                        Op::ShadowDeadReg,
                        &[Arg::Reg(first), Arg::Imm(i64::from(to_u32(count)))],
                    );
                }
            }
            Home::Area(offset) => {
                let size = self.types.mem(&ty).map_err(Unlowered::Type)?.size;
                let base = self.base.ok_or(Unlowered::Place)?;
                if size > 0 {
                    self.asm.emit(
                        Op::ShadowDead,
                        &[
                            Arg::Reg(base),
                            Arg::Imm(i64::from(offset)),
                            Arg::Imm(imm(size)),
                        ],
                    );
                }
            }
            // The caller's storage: it ends the storage, not this body.
            Home::Indirect(_) => {}
        }
        Ok(())
    }
}
