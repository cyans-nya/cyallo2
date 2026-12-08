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
use cyallo_mir::mir::{Aggregate, Constant, Operand, Place, Projection, Rvalue};

use super::Unlowered;
use super::body::BodyLowerer;
use super::cty::{CArg, CTy, Types};
use super::layout::{FAT_REF, Mem, Scalar, TAG, is_fat_ref};
use super::ops::{const_bits, literal, to_u32};
use crate::encode::{Arg, Assembler, Label};
use crate::op::Op;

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

/// A place: where it is, its type, and for a slice, the register holding
/// its length.
#[derive(Clone, Debug)]
pub(super) struct At {
    pub(super) loc: Loc,
    pub(super) ty: CTy,
    pub(super) len: Option<u32>,
}

/// Registers of the frame and what each holds.
#[derive(Clone, Debug)]
pub(super) struct Regs {
    pub(super) first: u32,
    pub(super) scalars: Vec<Scalar>,
}

impl Regs {
    /// The single scalar of a one-register value.
    pub(super) fn scalar(&self) -> Option<Scalar> {
        match self.scalars.as_slice() {
            [s] => Some(*s),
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
    match scalar.bytes() {
        1 => Op::MemStoreI8,
        2 => Op::MemStoreI16,
        4 => Op::MemStoreI32,
        _ => Op::MemStoreI64,
    }
}

/// A byte count as an immediate.
pub(super) fn imm(bytes: u64) -> i64 {
    i64::try_from(bytes).unwrap_or(i64::MAX)
}

impl<'a> BodyLowerer<'_, 'a> {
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
    pub(super) fn place(&mut self, place: &Place) -> Result<At, Unlowered> {
        let types = self.types;
        let local = place.local.index();
        // A virtual reference stands for what it points to; `*r` starts
        // there, and any other use of it needs an address it hasn't.
        let (mut loc, mut ty, mut len, steps) = match &self.vrefs[local] {
            Some(v) if place.projection.first() == Some(&Projection::Deref) => {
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
                // MIR's receiver adjustment `&*xs` views an array as a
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
                        CTy::Slice(Box::new(array.elem)),
                    )
                }
                (Projection::Deref, loc) => {
                    // An `rc` value is reached as a reference to a sized
                    // value is: its one register is the address.
                    let (inner, sized) = match &ty {
                        CTy::Ref { inner, sized, .. } => (inner, sized),
                        CTy::Pointer {
                            kind: PointerKind::Rc,
                            inner,
                        } => (inner, &true),
                        _ => return Err(Unlowered::Place),
                    };
                    // A reference to a slice holds its length after the
                    // address; any other unsized target isn't reached yet.
                    let words = if *sized {
                        1
                    } else if is_fat_ref(&ty) {
                        FAT_REF.len()
                    } else {
                        return Err(Unlowered::Place);
                    };
                    let first = match loc {
                        Loc::Regs(r) => r,
                        Loc::Mem { ptr, offset } => {
                            let s = self.scratch(words);
                            self.transfer(Dir::Load, s, ptr, offset, &ty)?;
                            s
                        }
                    };
                    if !*sized {
                        next_len = Some(first + 1);
                    }
                    (
                        Loc::Mem {
                            ptr: first,
                            offset: 0,
                        },
                        (**inner).clone(),
                    )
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
        Ok(At { loc, ty, len })
    }

    /// The register holding the index in local `local`.
    fn index_register(&mut self, local: cyallo_mir::mir::LocalId) -> Result<u32, Unlowered> {
        if let Home::Regs(r) = self.homes[local.index()] {
            return Ok(r);
        }
        let at = self.place(&Place::local(local))?;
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
        operand: &Operand,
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
                            scalars: FAT_REF.to_vec(),
                        })
                    }
                    _ => Ok(regs),
                }
            }
            Operand::Constant(constant) => {
                let first = self.scratch(like.len());
                let regs = Regs {
                    first,
                    scalars: like.to_vec(),
                };
                self.constant(constant, &regs)?;
                Ok(regs)
            }
        }
    }

    /// Writes a constant into `dest`.
    pub(super) fn constant(&mut self, constant: &Constant, dest: &Regs) -> Result<(), Unlowered> {
        match constant {
            Constant::Unit => Ok(()),
            Constant::Text { value, utf16 } => {
                if dest.scalars != FAT_REF {
                    return Err(Unlowered::Rvalue("a text literal not as a reference"));
                }
                let (at, len) = self.driver.text(value, *utf16);
                self.asm
                    .emit(Op::AddrData, &[Arg::Reg(dest.first), Arg::Imm(imm(at))]);
                self.asm.load(dest.first + 1, len);
                Ok(())
            }
            Constant::Lit {
                kind: LitKind::Int,
                text,
            } if dest.scalar() == Some(Scalar::Int) => {
                let value = super::int::parse(text).ok_or(Unlowered::Rvalue("a literal"))?;
                self.int_constant(dest.first, &value);
                Ok(())
            }
            Constant::Lit { kind, text } => {
                let Some(scalar) = dest.scalar() else {
                    return Err(Unlowered::Rvalue("a literal of a compound type"));
                };
                let bits = literal(*kind, text, scalar).ok_or(Unlowered::Rvalue("a literal"))?;
                self.asm.load(dest.first, bits);
                Ok(())
            }
            Constant::Const(def) => {
                let value = self.const_value(*def)?;
                let ty = self.const_ty(*def)?;
                let mut next = 0;
                self.const_registers(value, &ty, dest, &mut next)?;
                // A value of another shape than its destination.
                if next == dest.scalars.len() {
                    Ok(())
                } else {
                    Err(Unlowered::Const)
                }
            }
            Constant::Routine(..) => Err(Unlowered::Rvalue("a routine value")),
            Constant::Param {
                def,
                index,
                generic: false,
            } => match (self.subst.consts.get(&(*def, *index)), dest.scalar()) {
                // Any value, laid out as a `const` item's is.
                (Some(CArg::Const(value)), _) => {
                    let value = value.clone();
                    let ty = self.const_param_ty(*def, *index)?;
                    let mut next = 0;
                    self.const_registers(value.value(), &ty, dest, &mut next)?;
                    if next == dest.scalars.len() {
                        Ok(())
                    } else {
                        Err(Unlowered::Const)
                    }
                }
                // A type-building `fn`'s type parameter, run while
                // checking (Q44.8).
                (Some(&CArg::Type(ty)), Some(Scalar::Word)) => {
                    self.asm.load(dest.first, super::type_value::handle(ty));
                    Ok(())
                }
                _ => Err(Unlowered::Rvalue("a `const` parameter of this type")),
            },
            // A generic value, as `N` in `[N: usize]`, found from the
            // length of an array passed.
            Constant::Param {
                def,
                index,
                generic: true,
            } => match (self.subst.values.get(&(*def, *index)), dest.scalar()) {
                (Some(&value), Some(_)) => {
                    self.asm.load(dest.first, value);
                    Ok(())
                }
                _ => Err(Unlowered::Rvalue("a value parameter")),
            },
            Constant::ConstArg(..) => Err(Unlowered::Rvalue("a `const` argument here")),
            Constant::Type(ty) if self.types.checking && dest.scalar() == Some(Scalar::Word) => {
                self.type_constant(dest.first, *ty)
            }
            Constant::Type(_) => Err(Unlowered::Rvalue("a type value")),
            Constant::Variant { .. } => Err(Unlowered::Rvalue("a variant's constructor")),
            Constant::Error => Err(Unlowered::Rvalue("an expression with an error")),
        }
    }

    /// The type of the `index`-th parameter of `def`, a `const` one, in the
    /// instance being lowered.
    pub(super) fn const_param_ty(&self, def: DefId, index: u32) -> Result<CTy, Unlowered> {
        let sig = self.types.analysis.types.routines.get(&def);
        match sig.and_then(|sig| sig.params.get(index as usize)) {
            Some(&cyallo_air::types::ParamSig::Const { ty, .. }) => {
                Ok(self.types.concrete(ty, &self.subst))
            }
            _ => Err(Unlowered::Rvalue("a `const` parameter of this type")),
        }
    }

    /// What checking evaluated the `const` `def` to.
    fn const_value<'v>(&self, def: DefId) -> Result<&'v Value, Unlowered>
    where
        'a: 'v,
    {
        let types = self.types;
        types
            .analysis
            .types
            .const_values
            .get(&def)
            .ok_or(Unlowered::Unevaluated(def))
    }

    /// The type of the `const` `def`.
    fn const_ty(&self, def: DefId) -> Result<CTy, Unlowered> {
        let types = self.types;
        let ty = types
            .analysis
            .types
            .const_types
            .get(&def)
            .ok_or(Unlowered::Const)?;
        Ok(types.concrete(*ty, &super::Subst::default()))
    }

    /// Writes `value`, of type `ty`, into the registers of `dest` from
    /// `next` on.
    fn const_registers(
        &mut self,
        value: &Value,
        ty: &CTy,
        dest: &Regs,
        next: &mut usize,
    ) -> Result<(), Unlowered> {
        let types = self.types;
        match value {
            Value::Unit => Ok(()),
            Value::Tuple(items) => {
                let CTy::Tuple(tys) = ty else {
                    return Err(Unlowered::Const);
                };
                items
                    .iter()
                    .zip(tys)
                    .try_for_each(|(item, t)| self.const_registers(item, t, dest, next))
            }
            Value::Record(items) => {
                let Some(CTy::Shape(_, fields)) = types.expand(ty) else {
                    return Err(Unlowered::Const);
                };
                items
                    .iter()
                    .zip(&fields)
                    .try_for_each(|(item, (_, t))| self.const_registers(item, t, dest, next))
            }
            Value::Variant { index, payload } => {
                // The tag, then the payload in the words after it, as wide
                // as the widest variant's.
                let width = types.layout(ty).map_err(Unlowered::Type)?.len();
                let tag = dest.first + to_u32(*next);
                self.asm.load(tag, u64::from(*index));
                let (_, payload_ty) = types.payload(ty, *index).map_err(Unlowered::Type)?;
                let mut inner = *next + 1;
                self.const_registers(payload, &payload_ty, dest, &mut inner)?;
                *next += width;
                Ok(())
            }
            Value::Int { value, .. } if dest.scalars.get(*next) == Some(&Scalar::Int) => {
                self.int_constant(dest.first + to_u32(*next), value);
                *next += 1;
                Ok(())
            }
            _ => {
                let scalar = *dest.scalars.get(*next).ok_or(Unlowered::Const)?;
                let bits = const_bits(value, scalar).ok_or(Unlowered::Const)?;
                self.asm.load(dest.first + to_u32(*next), bits);
                *next += 1;
                Ok(())
            }
        }
    }

    /// Writes `value`, of type `ty`, into memory at `ptr + offset`.
    pub(super) fn const_in_memory(
        &mut self,
        ptr: u32,
        offset: i64,
        ty: &CTy,
        value: &Value,
    ) -> Result<(), Unlowered> {
        let types = self.types;
        let mark = self.scratch;
        match value {
            Value::Unit => {}
            Value::Tuple(items) => {
                for (i, item) in (0u32..).zip(items) {
                    let (at, t) = types.mem_element(ty, i).map_err(Unlowered::Type)?;
                    self.const_in_memory(ptr, offset + imm(at), &t, item)?;
                }
            }
            Value::Array(items) => {
                let array = types.array(ty).map_err(Unlowered::Type)?;
                for (i, item) in (0u64..).zip(items) {
                    let at = offset + imm(i * array.stride);
                    self.const_in_memory(ptr, at, &array.elem, item)?;
                }
            }
            Value::Record(items) => {
                let Some(CTy::Shape(_, fields)) = types.expand(ty) else {
                    return Err(Unlowered::Const);
                };
                for (item, (name, _)) in items.iter().zip(&fields) {
                    let (at, t) = types.mem_field(ty, *name).map_err(Unlowered::Type)?;
                    self.const_in_memory(ptr, offset + imm(at), &t, item)?;
                }
            }
            Value::Variant { index, payload } => {
                let tag = self.scratch(1);
                self.asm.load(tag, u64::from(*index));
                self.store_scalar(tag, ptr, offset, TAG);
                let (at, t) = types.mem_payload(ty, *index).map_err(Unlowered::Type)?;
                self.const_in_memory(ptr, offset + imm(at), &t, payload)?;
            }
            _ => {
                let scalars = types.layout(ty).map_err(Unlowered::Type)?;
                let regs = Regs {
                    first: self.scratch(scalars.len()),
                    scalars,
                };
                self.const_registers(value, ty, &regs, &mut 0)?;
                self.transfer(Dir::Store, regs.first, ptr, offset, ty)?;
            }
        }
        // As for an aggregate, a long array takes no more scratch than one
        // item.
        self.scratch = mark;
        Ok(())
    }

    /// `dest = operand`.
    pub(super) fn assign(&mut self, dest: &Regs, operand: &Operand) -> Result<(), Unlowered> {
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
    pub(super) fn address(&mut self, dest: &Regs, place: &Place) -> Result<(), Unlowered> {
        let at = self.place(place)?;
        let Loc::Mem { ptr, offset } = at.loc else {
            return Err(Unlowered::Place);
        };
        self.set_address(dest.first, ptr, offset);
        if let Some(len) = at.len {
            self.copy(dest.first + 1, len, 1);
        } else if dest.scalars == FAT_REF {
            // `&xs` of an array where a `&[]T` goes: MIR leaves the
            // coercion unwritten.
            let array = self.types.array(&at.ty).map_err(Unlowered::Type)?;
            self.asm.load(dest.first + 1, array.len);
        }
        Ok(())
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
        rvalue: &Rvalue,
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
            _ => Err(Unlowered::Rvalue("this kind of value of an array type")),
        }
    }

    /// Writes `value` to every element of the array type `ty` at
    /// `ptr + offset`: once, then copied along (`mem.fill`).
    fn fill(&mut self, ptr: u32, offset: i64, ty: &CTy, value: &Operand) -> Result<(), Unlowered> {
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
        operand: &Operand,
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
        kind: &Aggregate,
        operands: &[Operand],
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
                    return Err(Unlowered::Rvalue("a record with a bare `..`"));
                }
                for (name, operand) in fields.iter().zip(operands) {
                    let (at, t) = types.mem_field(ty, *name).map_err(Unlowered::Type)?;
                    parts.push((at, t, operand));
                }
            }
            Aggregate::Variant { index, .. } => {
                let tag = self.scratch(1);
                self.asm.load(tag, u64::from(*index));
                self.store_scalar(tag, ptr, offset, TAG);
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
        CTy::Prim(_)
        | CTy::Ref { .. }
        | CTy::Pointer {
            kind: PointerKind::Rc,
            ..
        } => {
            // One scalar, or a slice's address and length, a word each.
            flat(asm, reg, offset, &scalars, scalar);
        }
        // A `Vec` or `Box` is words, as Rust's are.
        _ if types.owned(ty).is_some() => flat(asm, reg, offset, &scalars, scalar),
        CTy::Tuple(items) => {
            for i in 0..to_u32(items.len()) {
                let (r, t) = types.element(ty, i).map_err(Unlowered::Type)?;
                let (m, _) = types.mem_element(ty, i).map_err(Unlowered::Type)?;
                part(asm, r, m, &t)?;
            }
        }
        _ => match types.expand(ty) {
            Some(CTy::Shape(_, fields)) => {
                for (name, _) in &fields {
                    let (r, t) = types.field(ty, *name).map_err(Unlowered::Type)?;
                    let (m, _) = types.mem_field(ty, *name).map_err(Unlowered::Type)?;
                    part(asm, r, m, &t)?;
                }
            }
            Some(CTy::Enum(variants)) => {
                scalar(asm, reg, offset, TAG);
                transfer_payload(asm, types, at, dir, ty, &variants)?;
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

/// Moves an enum's payload, its tag in `at.reg`, as its variant lays it
/// out: a `br.case` on the tag, to one arm per variant with a payload.
fn transfer_payload(
    asm: &mut Assembler,
    types: Types<'_>,
    at: Slot,
    dir: Dir,
    ty: &CTy,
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
    let cases = arms
        .iter()
        .zip(&labels)
        .map(|(&(index, _), &label)| (u64::from(index), label))
        .collect();
    let table = asm.table(cases, end);
    asm.emit(Op::BrCase, &[Arg::Reg(reg), Arg::Table(table)]);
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
