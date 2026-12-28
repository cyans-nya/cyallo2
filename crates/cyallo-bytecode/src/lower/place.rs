//! Places and values: where a place is, reading and writing it, and moving
//! values between registers and the frame area (Q39.7).
//!
//! A place is either in registers of the frame, or in memory at an address
//! a register holds plus a byte offset. A local that lives in the frame
//! area is in memory at the frame's base register; one passed by address,
//! at the register holding that address. A scalar in memory is read and
//! written at its own width; a value with registers moves to and from
//! memory one scalar at a time, an enum's payload as its variant lays it
//! out. A value that lives only in memory, as an array, moves by `mem.copy`.

use cyallo_air::DefId;
use cyallo_air::types::Value;
use cyallo_hir::hir::{LitKind, PointerKind};
use cyallo_mir::MirAlloc;
use cyallo_mir::mir::{Aggregate, Constant, Operand, Place, Projection, Rvalue};
use std::sync::Arc;

use super::Unlowered;
use super::body::BodyLowerer;
use super::cty::{CArg, CTy, Types};
use super::layout::{FAT_REF, Mem, Scalar, Scalars, is_fat_ref, is_word_pointer};
use super::ops::{const_bits, literal, to_u32};
use super::tag::Tag;
use super::unlowered::Built;
use crate::encode::{Arg, Assembler, Label};
use crate::op::Op;

mod constant;

/// Where a local lives.
#[derive(Clone, Copy, Debug)]
pub(super) enum Home {
    /// In registers, from this one.
    Regs(u32),
    /// In the frame area, at this byte.
    Area(u32),
    /// Behind the address this register holds: a result or parameter
    /// passed by address.
    Indirect(u32),
}

/// Where a place is: in registers of the frame, or in memory at the
/// address a register holds plus a byte offset.
#[derive(Clone, Copy, Debug)]
pub(super) enum Loc {
    Regs(u32),
    Mem { ptr: u32, offset: i64 },
}

/// A place: where it is, its type, for a slice, the register holding its
/// length, and if it lies in a `gc` object that may change, the register
/// holding where it was reached through that object's pointer: a write
/// there is followed by `gc.barrier` (Q60.7).
#[derive(Clone, Debug)]
pub(super) struct At {
    pub(super) loc: Loc,
    pub(super) ty: CTy,
    pub(super) len: Option<u32>,
    pub(super) barrier: Option<u32>,
}

/// Registers of the frame and what each holds.
#[derive(Clone, Debug)]
pub(super) struct Regs {
    pub(super) first: u32,
    pub(super) scalars: Scalars,
}

impl Regs {
    /// The single scalar of a one-register value.
    pub(super) fn scalar(&self) -> Option<Scalar> {
        match self.scalars[..] {
            [s] => Some(s),
            _ => None,
        }
    }
}

/// Which way a value moves between registers and memory.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Dir {
    Load,
    Store,
}

/// The instruction that reads a scalar from memory.
fn load_op(scalar: Scalar) -> Op {
    match scalar {
        Scalar::I8 => Op::MemLoadI8,
        Scalar::U8 | Scalar::Bool => Op::MemLoadU8,
        Scalar::I16 => Op::MemLoadI16,
        Scalar::U16 => Op::MemLoadU16,
        Scalar::I32 => Op::MemLoadI32,
        Scalar::U32 | Scalar::Char | Scalar::F32 => Op::MemLoadU32,
        Scalar::I64 | Scalar::U64 | Scalar::F64 | Scalar::Word | Scalar::Int => Op::MemLoadI64,
    }
}

/// The instruction that writes a scalar to memory.
fn store_op(scalar: Scalar) -> Op {
    match scalar {
        Scalar::I8 | Scalar::U8 | Scalar::Bool => Op::MemStoreI8,
        Scalar::I16 | Scalar::U16 => Op::MemStoreI16,
        Scalar::I32 | Scalar::U32 | Scalar::Char | Scalar::F32 => Op::MemStoreI32,
        Scalar::I64 | Scalar::U64 | Scalar::F64 | Scalar::Word | Scalar::Int => Op::MemStoreI64,
    }
}

/// A byte count as an immediate.
pub(super) fn imm(bytes: u64) -> i64 {
    i64::try_from(bytes).unwrap_or(i64::MAX)
}

impl<'a, A: MirAlloc> BodyLowerer<'_, 'a, A> {
    /// Takes `count` scratch registers.
    pub(super) fn scratch(&mut self, count: usize) -> u32 {
        let first = self.region + self.scratch;
        self.scratch += to_u32(count);
        self.region_size = self.region_size.max(self.scratch);
        first
    }

    /// Takes room for a value laid out as `mem` in the frame area, for
    /// this statement; gives where it starts.
    pub(super) fn area_slot(&mut self, mem: Mem) -> i64 {
        let at = self.area_scratch.next_multiple_of(mem.align);
        self.area_scratch = at + mem.size;
        self.area_scratch_size = self.area_scratch_size.max(self.area_scratch);
        imm(self.area_start + at)
    }

    /// Where local `local` is.
    fn home(&self, local: usize) -> Result<Loc, Unlowered> {
        Ok(match self.homes[local] {
            Home::Regs(r) => Loc::Regs(r),
            Home::Area(offset) => Loc::Mem {
                ptr: self.base.ok_or(Unlowered::Place)?,
                offset: i64::from(offset),
            },
            Home::Indirect(r) => Loc::Mem { ptr: r, offset: 0 },
        })
    }

    /// Where a place is. Going through a reference held in memory loads
    /// it into a scratch register, and so does an element's address.
    pub(super) fn place(&mut self, place: &Place<A>) -> Result<At, Unlowered> {
        let types = self.types;
        let local = place.local.index();
        // A virtual reference stands for what it points to; `r.*` starts
        // there, and any other use of it needs an address it hasn't.
        let mut gc = None;
        let (mut loc, mut ty, mut len, steps) = match &self.vrefs[local] {
            Some(v) if place.projection.first() == Some(&Projection::Deref) => {
                gc = v.at.barrier;
                (v.at.loc, v.at.ty.clone(), v.at.len, &place.projection[1..])
            }
            Some(v) => {
                let root = v.root;
                return Err(self.escape(root));
            }
            None => (
                self.home(local)?,
                self.tys[local].clone(),
                None,
                &place.projection[..],
            ),
        };
        for step in steps {
            // A closure's body reaches a capture as `_1.name`, though `_1`
            // is a reference to the record of them: a field of a reference
            // is a field of what it points to.
            if matches!(step, Projection::Field(_)) && matches!(ty, CTy::Ref { .. }) {
                (loc, ty, len) = self.deref_loc(loc, &ty)?;
            }
            let mut next_len = None;
            let (next_loc, next_ty) = match (step, loc) {
                (Projection::Field(name), Loc::Regs(r)) => {
                    let (at, t) = types.field(&ty, *name).map_err(Unlowered::Type)?;
                    (Loc::Regs(r + to_u32(at)), t)
                }
                (Projection::Field(name), Loc::Mem { ptr, offset }) => {
                    let (at, t) = types.mem_field(&ty, *name).map_err(Unlowered::Type)?;
                    (
                        Loc::Mem {
                            ptr,
                            offset: offset + imm(at),
                        },
                        t,
                    )
                }
                (Projection::TupleField(i), Loc::Regs(r)) => {
                    let (at, t) = types.element(&ty, *i).map_err(Unlowered::Type)?;
                    (Loc::Regs(r + to_u32(at)), t)
                }
                (Projection::TupleField(i), Loc::Mem { ptr, offset }) => {
                    let (at, t) = types.mem_element(&ty, *i).map_err(Unlowered::Type)?;
                    (
                        Loc::Mem {
                            ptr,
                            offset: offset + imm(at),
                        },
                        t,
                    )
                }
                (Projection::Downcast { index, .. }, Loc::Regs(r)) => {
                    let (at, t) = types.payload(&ty, *index).map_err(Unlowered::Type)?;
                    (Loc::Regs(r + to_u32(at)), t)
                }
                (Projection::Downcast { index, .. }, Loc::Mem { ptr, offset }) => {
                    let (at, t) = types.mem_payload(&ty, *index).map_err(Unlowered::Type)?;
                    (
                        Loc::Mem {
                            ptr,
                            offset: offset + imm(at),
                        },
                        t,
                    )
                }
                // MIR's receiver adjustment `&xs.*` views an array as a
                // slice: the same bytes, with its length.
                (
                    Projection::Deref,
                    Loc::Mem {
                        ptr: array_ptr,
                        offset: array_offset,
                    },
                ) if matches!(ty, CTy::Array { .. }) => {
                    let array = types.array(&ty).map_err(Unlowered::Type)?;
                    let n = self.scratch(1);
                    self.asm.load(n, array.len);
                    next_len = Some(n);
                    (
                        Loc::Mem {
                            ptr: array_ptr,
                            offset: array_offset,
                        },
                        CTy::Slice(Arc::new(array.elem)),
                    )
                }
                (Projection::Deref, loc) => {
                    let (loc, inner, len) = self.deref_loc(loc, &ty)?;
                    if let (CTy::Pointer { kind, .. }, Loc::Mem { ptr, .. }) = (&ty, loc)
                        && needs_barrier(*kind)
                    {
                        gc = Some(ptr);
                    }
                    next_len = len;
                    (loc, inner)
                }
                (Projection::Index(index), Loc::Mem { ptr, offset }) => {
                    let i = self.index_register(*index)?;
                    let s = self.scratch(1);
                    let elem = if let (CTy::Slice(elem), Some(len)) = (&ty, len) {
                        let stride = types.mem(elem).map_err(Unlowered::Type)?.size;
                        self.asm.emit(
                            Op::AddrElem,
                            &[
                                Arg::Reg(s),
                                Arg::Reg(ptr),
                                Arg::Reg(i),
                                Arg::Reg(len),
                                Arg::Imm(imm(stride)),
                            ],
                        );
                        (**elem).clone()
                    } else {
                        let array = types.array(&ty).map_err(Unlowered::Type)?;
                        self.asm.emit(
                            Op::AddrElemN,
                            &[
                                Arg::Reg(s),
                                Arg::Reg(ptr),
                                Arg::Reg(i),
                                Arg::Imm(imm(array.stride)),
                                Arg::Imm(imm(array.len)),
                            ],
                        );
                        array.elem
                    };
                    (Loc::Mem { ptr: s, offset }, elem)
                }
                (Projection::Index(_), Loc::Regs(_)) => return Err(Unlowered::Place),
            };
            loc = next_loc;
            ty = next_ty;
            len = next_len;
        }
        Ok(At {
            loc,
            ty,
            len,
            barrier: gc,
        })
    }

    /// What the reference, `rc` value or `gc` pointer of type `ty` at
    /// `loc` points to: where, its type, and the register of its length if
    /// it has one.
    fn deref_loc(&mut self, loc: Loc, ty: &CTy) -> Result<(Loc, CTy, Option<u32>), Unlowered> {
        // An `rc` value or a `gc` pointer is reached as a reference to a
        // sized value is: its one register is the address.
        let (inner, sized) = match ty {
            CTy::Ref { inner, sized, .. } => (inner, sized),
            CTy::Pointer { kind, inner } if derefs_as_address(*kind) => (inner, &true),
            _ => return Err(Unlowered::Place),
        };
        // A reference to a slice holds its length after the address; any
        // other unsized target isn't reached yet.
        let words = if *sized {
            1
        } else if is_fat_ref(ty) {
            FAT_REF.len()
        } else {
            return Err(Unlowered::Place);
        };
        let first = match loc {
            Loc::Regs(r) => r,
            Loc::Mem { ptr, offset } => {
                let s = self.scratch(words);
                self.transfer(Dir::Load, s, ptr, offset, ty)?;
                s
            }
        };
        let len = (!*sized).then_some(first + 1);
        Ok((
            Loc::Mem {
                ptr: first,
                offset: 0,
            },
            (**inner).clone(),
            len,
        ))
    }

    /// The register holding the index in local `local`.
    fn index_register(&mut self, local: cyallo_mir::mir::LocalId) -> Result<u32, Unlowered> {
        if let Home::Regs(r) = self.homes[local.index()] {
            return Ok(r);
        }
        let at = self.place(&self.body().place(local))?;
        Ok(self.read(&at)?.first)
    }

    /// The registers a place's value is in: its own, or scratch registers
    /// loaded from memory.
    pub(super) fn read(&mut self, at: &At) -> Result<Regs, Unlowered> {
        let scalars = self.types.layout(&at.ty).map_err(Unlowered::Type)?;
        let first = match at.loc {
            Loc::Regs(first) => first,
            Loc::Mem { ptr, offset } => {
                let first = self.scratch(scalars.len());
                self.transfer(Dir::Load, first, ptr, offset, &at.ty)?;
                first
            }
        };
        Ok(Regs { first, scalars })
    }

    /// The registers to compute a value for a place in: its own, or
    /// scratch registers [`Self::commit`] stores to memory.
    pub(super) fn target(&mut self, at: &At) -> Result<Regs, Unlowered> {
        let scalars = self.types.layout(&at.ty).map_err(Unlowered::Type)?;
        let first = match at.loc {
            Loc::Regs(first) => first,
            Loc::Mem { .. } => self.scratch(scalars.len()),
        };
        Ok(Regs { first, scalars })
    }

    /// Stores what was computed in `regs` to a place in memory.
    pub(super) fn commit(&mut self, at: &At, regs: &Regs) -> Result<(), Unlowered> {
        match at.loc {
            Loc::Regs(_) => Ok(()),
            Loc::Mem { ptr, offset } => self.transfer(Dir::Store, regs.first, ptr, offset, &at.ty),
        }
    }

    /// `dst = memory[ptr + offset]`, a `scalar`.
    pub(super) fn load_scalar(&mut self, dst: u32, ptr: u32, offset: i64, scalar: Scalar) {
        load_scalar(&mut self.asm, dst, ptr, offset, scalar);
    }

    /// `memory[ptr + offset] = src`, a `scalar`.
    pub(super) fn store_scalar(&mut self, src: u32, ptr: u32, offset: i64, scalar: Scalar) {
        store_scalar(&mut self.asm, src, ptr, offset, scalar);
    }

    /// Moves a value of type `ty` between the registers from `reg` and
    /// memory at `ptr + offset`.
    pub(super) fn transfer(
        &mut self,
        dir: Dir,
        reg: u32,
        ptr: u32,
        offset: i64,
        ty: &CTy,
    ) -> Result<(), Unlowered> {
        transfer(
            &mut self.asm,
            self.types,
            Slot { reg, ptr, offset },
            dir,
            ty,
        )
    }

    /// The registers an operand is in, loading a constant into scratch
    /// registers as `like` lays out. A `&[N]T` read where a `&[]T` goes
    /// becomes one, its length `N`: MIR leaves that coercion unwritten.
    pub(super) fn operand(
        &mut self,
        operand: &Operand<A>,
        like: &[Scalar],
    ) -> Result<Regs, Unlowered> {
        match operand {
            Operand::Copy(place) | Operand::Move(place) => {
                let at = self.place(place)?;
                let regs = self.read(&at)?;
                match (&at.ty, like == FAT_REF) {
                    (CTy::Ref { inner, .. }, true) if regs.scalars.len() == 1 => {
                        let CTy::Array { len: Some(n), .. } = **inner else {
                            return Ok(regs);
                        };
                        let first = self.scratch(FAT_REF.len());
                        self.copy(first, regs.first, 1);
                        self.asm.load(first + 1, n);
                        Ok(Regs {
                            first,
                            scalars: self.types.layouts.list(&FAT_REF),
                        })
                    }
                    _ => Ok(regs),
                }
            }
            Operand::Constant(constant) => {
                let first = self.scratch(like.len());
                let regs = Regs {
                    first,
                    scalars: self.types.layouts.list(like),
                };
                self.constant(constant, &regs)?;
                Ok(regs)
            }
        }
    }

    /// `dest = operand`.
    pub(super) fn assign(&mut self, dest: &Regs, operand: &Operand<A>) -> Result<(), Unlowered> {
        if let Operand::Constant(constant) = operand {
            return self.constant(constant, dest);
        }
        let src = self.operand(operand, &dest.scalars)?;
        self.copy(
            dest.first,
            src.first,
            dest.scalars.len().min(src.scalars.len()),
        );
        // A copied `Int` has one more owner (Q44.7).
        if let Operand::Copy(_) = operand {
            self.retain_ints(dest);
        }
        Ok(())
    }

    /// Copies `count` registers.
    pub(super) fn copy(&mut self, dst: u32, src: u32, count: usize) {
        if dst == src {
            return;
        }
        for i in 0..to_u32(count) {
            self.asm
                .emit(Op::MoveReg, &[Arg::Reg(dst + i), Arg::Reg(src + i)]);
        }
    }

    /// `dst = ptr + offset`.
    pub(super) fn set_address(&mut self, dst: u32, ptr: u32, offset: i64) {
        if offset == 0 {
            self.copy(dst, ptr, 1);
        } else {
            self.asm.emit(
                Op::AddrOffset,
                &[Arg::Reg(dst), Arg::Reg(ptr), Arg::Imm(offset)],
            );
        }
    }

    /// A register holding `ptr + offset`: `ptr` itself, or a scratch one.
    fn address_register(&mut self, ptr: u32, offset: i64) -> u32 {
        if offset == 0 {
            return ptr;
        }
        let s = self.scratch(1);
        self.set_address(s, ptr, offset);
        s
    }

    /// `&place`: its address. Whatever has its address taken lives in
    /// memory.
    /// A slice's reference also takes its length.
    pub(super) fn address(&mut self, dest: &Regs, place: &Place<A>) -> Result<At, Unlowered> {
        let at = self.place(place)?;
        let Loc::Mem { ptr, offset } = at.loc else {
            return Err(Unlowered::Place);
        };
        self.set_address(dest.first, ptr, offset);
        if let Some(len) = at.len {
            self.copy(dest.first + 1, len, 1);
        } else if *dest.scalars == FAT_REF {
            // `&xs` of an array where a `&[]T` goes: MIR leaves the
            // coercion unwritten.
            let array = self.types.array(&at.ty).map_err(Unlowered::Type)?;
            self.asm.load(dest.first + 1, array.len);
        }
        Ok(at)
    }

    /// Copies a value of type `ty` that lives in memory, from `src` to
    /// `ptr + offset`.
    pub(super) fn copy_memory(
        &mut self,
        ptr: u32,
        offset: i64,
        src: &At,
        ty: &CTy,
    ) -> Result<(), Unlowered> {
        let Loc::Mem {
            ptr: from,
            offset: from_offset,
        } = src.loc
        else {
            return Err(Unlowered::Place);
        };
        let size = self.types.mem(ty).map_err(Unlowered::Type)?.size;
        if size == 0 {
            return Ok(());
        }
        let to = self.address_register(ptr, offset);
        let from = self.address_register(from, from_offset);
        self.asm.emit(
            Op::MemCopy,
            &[Arg::Reg(to), Arg::Reg(from), Arg::Imm(imm(size))],
        );
        Ok(())
    }

    // ---- Values that live in memory ----

    /// Computes `rvalue`, a value of type `ty` with no registers, into
    /// memory at `ptr + offset`.
    pub(super) fn rvalue_in_memory(
        &mut self,
        ptr: u32,
        offset: i64,
        ty: &CTy,
        rvalue: &Rvalue<A>,
    ) -> Result<(), Unlowered> {
        match rvalue {
            Rvalue::Use(operand) => self.write_operand(ptr, offset, ty, operand),
            Rvalue::Aggregate(kind, operands) => {
                self.aggregate_in_memory(ptr, offset, ty, kind, operands)
            }
            Rvalue::Repeat(value, _) => {
                let array = self.types.array(ty).map_err(Unlowered::Type)?;
                if array.len == 0 {
                    return Ok(());
                }
                self.fill(ptr, offset, ty, value)
            }
            _ => Err(Unlowered::Rvalue(Built::ArrayValueKind)),
        }
    }

    /// Writes `value` to every element of the array type `ty` at
    /// `ptr + offset`: once, then copied along (`mem.fill`).
    fn fill(
        &mut self,
        ptr: u32,
        offset: i64,
        ty: &CTy,
        value: &Operand<A>,
    ) -> Result<(), Unlowered> {
        let array = self.types.array(ty).map_err(Unlowered::Type)?;
        self.write_operand(ptr, offset, &array.elem, value)?;
        if array.len > 1 && array.stride > 0 {
            let at = self.address_register(ptr, offset);
            self.asm.emit(
                Op::MemFill,
                &[
                    Arg::Reg(at),
                    Arg::Imm(imm(array.stride)),
                    Arg::Imm(imm(array.len)),
                ],
            );
        }
        Ok(())
    }

    /// Writes an operand of type `ty` to memory at `ptr + offset`.
    fn write_operand(
        &mut self,
        ptr: u32,
        offset: i64,
        ty: &CTy,
        operand: &Operand<A>,
    ) -> Result<(), Unlowered> {
        match self.types.layout(ty) {
            Ok(scalars) => {
                let regs = self.operand(operand, &scalars)?;
                self.transfer(Dir::Store, regs.first, ptr, offset, ty)
            }
            Err(unlaid) => match operand {
                Operand::Copy(place) | Operand::Move(place) => {
                    let src = self.place(place)?;
                    self.copy_memory(ptr, offset, &src, ty)
                }
                Operand::Constant(Constant::Const(def)) => {
                    let value = self.const_value(*def)?;
                    self.const_in_memory(ptr, offset, ty, value)
                }
                Operand::Constant(_) => Err(Unlowered::Type(unlaid)),
            },
        }
    }

    /// A tuple, record, variant or array built in memory, part by part.
    fn aggregate_in_memory(
        &mut self,
        ptr: u32,
        offset: i64,
        ty: &CTy,
        kind: &Aggregate<A>,
        operands: &[Operand<A>],
    ) -> Result<(), Unlowered> {
        // `[0, 0, 0, 0]` is `[0; 4]` written out.
        if let (Aggregate::Array, [first @ Operand::Constant(_), rest @ ..]) = (kind, operands)
            && !rest.is_empty()
            && rest.iter().all(|o| o == first)
        {
            return self.fill(ptr, offset, ty, first);
        }
        let types = self.types;
        let mut parts = Vec::with_capacity(operands.len());
        match kind {
            Aggregate::Tuple => {
                for (i, operand) in operands.iter().enumerate() {
                    let (at, t) = types.mem_element(ty, to_u32(i)).map_err(Unlowered::Type)?;
                    parts.push((at, t, operand));
                }
            }
            Aggregate::Record { fields, rest, .. } => {
                if *rest {
                    return Err(Unlowered::Rvalue(Built::BareRest));
                }
                for (name, operand) in fields.iter().zip(operands) {
                    let (at, t) = types.mem_field(ty, *name).map_err(Unlowered::Type)?;
                    parts.push((at, t, operand));
                }
            }
            Aggregate::Variant { index, .. } => {
                let tag = self.scratch(1);
                types.tag(ty).map_err(Unlowered::Type)?.set_memory(
                    &mut self.asm,
                    ptr,
                    offset,
                    *index,
                    tag,
                );
                if let Some(operand) = operands.first() {
                    let (at, t) = types.mem_payload(ty, *index).map_err(Unlowered::Type)?;
                    parts.push((at, t, operand));
                }
            }
            Aggregate::Array => {
                let array = types.array(ty).map_err(Unlowered::Type)?;
                for (i, operand) in (0u64..).zip(operands) {
                    parts.push((i * array.stride, array.elem.clone(), operand));
                }
            }
        }
        // Each part's scratch registers are free once it is written, so a
        // long array takes no more than its largest element.
        let mark = self.scratch;
        for (at, t, operand) in parts {
            self.write_operand(ptr, offset + imm(at), &t, operand)?;
            self.scratch = mark;
        }
        Ok(())
    }
}

/// Registers from `reg`, and memory at `ptr + offset`: the two ends of a
/// [`transfer`].
#[derive(Clone, Copy)]
pub(super) struct Slot {
    pub(super) reg: u32,
    pub(super) ptr: u32,
    pub(super) offset: i64,
}

/// `dst = memory[ptr + offset]`, a `scalar`.
pub(super) fn load_scalar(asm: &mut Assembler, dst: u32, ptr: u32, offset: i64, scalar: Scalar) {
    asm.emit(
        load_op(scalar),
        &[Arg::Reg(dst), Arg::Reg(ptr), Arg::Imm(offset)],
    );
}

/// `memory[ptr + offset] = src`, a `scalar`.
pub(super) fn store_scalar(asm: &mut Assembler, src: u32, ptr: u32, offset: i64, scalar: Scalar) {
    asm.emit(
        store_op(scalar),
        &[Arg::Reg(ptr), Arg::Imm(offset), Arg::Reg(src)],
    );
}

/// Moves a value of type `ty` between the registers and the memory `at`
/// names, one scalar at a time, an enum's payload as its variant lays it
/// out. Code lowering writes itself, as `Vec`'s methods, moves values by
/// the same rules as a body does.
pub(super) fn transfer(
    asm: &mut Assembler,
    types: Types<'_>,
    at: Slot,
    dir: Dir,
    ty: &CTy,
) -> Result<(), Unlowered> {
    let Slot { reg, ptr, offset } = at;
    let scalars = types.layout(ty).map_err(Unlowered::Type)?;
    let scalar = |asm: &mut Assembler, reg, offset, scalar| match dir {
        Dir::Load => load_scalar(asm, reg, ptr, offset, scalar),
        Dir::Store => store_scalar(asm, reg, ptr, offset, scalar),
    };
    let part = |asm: &mut Assembler, r: usize, m: u64, t: &CTy| {
        let at = Slot {
            reg: reg + to_u32(r),
            ptr,
            offset: offset + imm(m),
        };
        transfer(asm, types, at, dir, t)
    };
    match ty {
        CTy::Prim(_) | CTy::Ranged(_) | CTy::Ref { .. } => {
            // One scalar, or a slice's address and length, a word each.
            flat(asm, reg, offset, &scalars, scalar);
        }
        _ if is_word_pointer(ty) => {
            flat(asm, reg, offset, &scalars, scalar);
        }
        // A `Vec` or `Box` is words, as Rust's are, and so is a routine
        // value.
        _ if types.owned(ty).is_some() => flat(asm, reg, offset, &scalars, scalar),
        CTy::Routine { .. } => flat(asm, reg, offset, &scalars, scalar),
        CTy::Tuple(items) => {
            for i in 0..to_u32(items.len()) {
                let (r, t) = types.element(ty, i).map_err(Unlowered::Type)?;
                let (m, _) = types.mem_element(ty, i).map_err(Unlowered::Type)?;
                part(asm, r, m, &t)?;
            }
        }
        _ => match types.expand(ty) {
            Some(CTy::Shape(_, fields)) => {
                for (name, _) in fields.iter() {
                    let (r, t) = types.field(ty, *name).map_err(Unlowered::Type)?;
                    let (m, _) = types.mem_field(ty, *name).map_err(Unlowered::Type)?;
                    part(asm, r, m, &t)?;
                }
            }
            Some(CTy::Enum(variants)) => {
                let tag = types.tag(ty).map_err(Unlowered::Type)?;
                scalar(
                    asm,
                    reg + tag.in_register()?,
                    offset + imm(tag.offset),
                    tag.scalar,
                );
                // All there is of a one-register enum without a tag of its
                // own.
                if tag.full().is_none() || scalars.len() > 1 {
                    transfer_payload(asm, types, at, dir, (ty, tag), &variants)?;
                }
            }
            _ => return Err(Unlowered::Place),
        },
    }
    Ok(())
}

/// Moves `scalars`, laid one after another from `offset`.
fn flat(
    asm: &mut Assembler,
    reg: u32,
    offset: i64,
    scalars: &[Scalar],
    mut scalar: impl FnMut(&mut Assembler, u32, i64, Scalar),
) {
    let mut at = offset;
    for (r, &s) in (reg..).zip(scalars) {
        scalar(asm, r, at, s);
        at += imm(s.bytes());
    }
}

/// Moves an enum's payload, its tag already in its register, as its
/// variant lays it out: a `br.case` on the tag, to one arm per variant with
/// a payload.
fn transfer_payload(
    asm: &mut Assembler,
    types: Types<'_>,
    at: Slot,
    dir: Dir,
    (ty, tag): (&CTy, Tag),
    variants: &[(cyallo_lexer::Symbol, Option<CTy>)],
) -> Result<(), Unlowered> {
    let Slot { reg, ptr, offset } = at;
    let mut arms = Vec::new();
    for (index, (_, payload)) in variants.iter().enumerate() {
        let Some(payload) = payload else { continue };
        if !types.layout(payload).map_err(Unlowered::Type)?.is_empty() {
            arms.push((to_u32(index), payload.clone()));
        }
    }
    if arms.is_empty() {
        return Ok(());
    }
    let end = asm.label();
    let labels: Vec<Label> = arms.iter().map(|_| asm.label()).collect();
    let table = if tag.full().is_some() {
        // Any value but the other variants' is its one payload.
        asm.table(
            tag.others().map(|(_, value)| (value, end)).collect(),
            labels[0],
        )
    } else {
        let cases = arms
            .iter()
            .zip(&labels)
            .map(|(&(index, _), &label)| (u64::from(index), label))
            .collect();
        asm.table(cases, end)
    };
    let tag = reg + tag.in_register()?;
    asm.emit(Op::BrCase, &[Arg::Reg(tag), Arg::Table(table)]);
    for ((index, payload), label) in arms.iter().zip(labels) {
        asm.bind(label);
        let (r, _) = types.payload(ty, *index).map_err(Unlowered::Type)?;
        let (m, _) = types.mem_payload(ty, *index).map_err(Unlowered::Type)?;
        let part = Slot {
            reg: reg + to_u32(r),
            ptr,
            offset: offset + imm(m),
        };
        transfer(asm, types, part, dir, payload)?;
        asm.emit(Op::Br, &[Arg::Target(end)]);
    }
    asm.bind(end);
    Ok(())
}

/// True if a pointer of kind `kind` holds the address of what it points
/// to, so a dereference reads through it as through a reference. A `weak
/// gc` is upgraded first, and an `indirect gc` holds the index of a root.
pub(super) fn derefs_as_address(kind: PointerKind) -> bool {
    match kind {
        PointerKind::Rc | PointerKind::Gc | PointerKind::FrozenGc | PointerKind::PinnedGc => true,
        PointerKind::WeakGc | PointerKind::WeakRc | PointerKind::IndirectGc => false,
    }
}

/// True if a pointer of kind `kind` reaches a `gc` object that may be
/// written, so a write through it is followed by `gc.barrier`.
fn needs_barrier(kind: PointerKind) -> bool {
    match kind {
        PointerKind::Gc | PointerKind::PinnedGc | PointerKind::IndirectGc => true,
        PointerKind::FrozenGc | PointerKind::WeakGc | PointerKind::Rc | PointerKind::WeakRc => {
            false
        }
    }
}
