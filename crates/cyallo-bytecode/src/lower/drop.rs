//! `rc` values and destructors (Q44.6, Q44.7).
//!
//! An `rc` value is a pointer to its payload on the heap, with its strong
//! and weak counts in the two words before it, as Rust's `RcBox`. `rc x`
//! allocates the block, counts one owner and moves `x` in.
//!
//! Dropping a value runs its drop glue: a function lowering makes for each
//! type that needs one ([`super::Helper::Drop`]), taking a pointer to the
//! value, as Rust's `drop_in_place`. It calls the type's `Drop` impl, if
//! it has one, then drops each part: a field, an enum's payload under its
//! tag, each element of an array, the value an `rc` points to once its
//! last owner is gone, and the digits of a big `Int`. A type that holds
//! itself through an `rc` calls its own glue, so the glue is a function,
//! not code put in place.
//!
//! A `weak rc` isn't lowered yet, so the weak count stays zero and the last
//! owner frees the block.

use cyallo_hir::LangDecl;
use cyallo_hir::hir::{PointerKind, ShapeKind};
use cyallo_mir::MirAlloc;
use cyallo_mir::mir::{LocalId, Operand, Place, Projection};

use super::body::{BodyLowerer, Failure, place_ty};
use super::cty::{CTy, Subst, Types};
use super::gc::Block;
use super::instance::Index;
use super::layout::is_run;
use super::ops::to_u32;
use super::owned::{Owned, VEC_CAP, VEC_LEN, VEC_PTR};
use super::place::{Dir, Loc, Regs};
use super::unlowered::Built;
use super::{Driver, Helper, Instance, Unlowered};
use crate::encode::{Arg, Assembler};
use crate::module::{Function, StackMaps, Trace};
use crate::op::Op;

/// How deeply types nest before a drop is taken to need a destructor.
const MAX_DROP_DEPTH: u32 = 64;

/// The bytes before an `rc` value's own: its strong and weak counts.
pub(super) const RC_HEADER: i64 = 2 * size_of::<u64>() as i64;

/// The glue's registers: the pointer to the value, three to work in, and
/// the window its calls take, whose first register is their one parameter.
const VALUE: u32 = 0;
const T1: u32 = 1;
const T2: u32 = 2;
const T3: u32 = 3;
const WINDOW: u32 = 4;

/// The bytes in a word: where a routine value's vtable index is.
const WORD: i64 = size_of::<u64>() as i64;

/// True if a value of type `ty` does something when dropped: it has a
/// `Drop` impl, is an `rc` value, or holds one of those.
pub(super) fn needs_drop(types: Types<'_>, index: &Index, ty: &CTy) -> bool {
    needs_drop_at(types, index, ty, 0)
}

fn needs_drop_at(types: Types<'_>, index: &Index, ty: &CTy, depth: u32) -> bool {
    if depth > MAX_DROP_DEPTH {
        return true;
    }
    if is_rc(ty)
        || types.is_int(ty)
        || types.owned(ty).is_some()
        || index.has_impl(types, LangDecl::Drop, ty)
    {
        return true;
    }
    let inner = |t: &CTy| needs_drop_at(types, index, t, depth + 1);
    match ty {
        CTy::Array { elem, .. } => inner(elem),
        CTy::Tuple(items) => items.iter().any(inner),
        // Dropping a registered root takes its registration back (Q60.6).
        CTy::Pointer { kind, .. } => {
            matches!(kind, PointerKind::PinnedGc | PointerKind::IndirectGc)
        }
        CTy::Prim(_) | CTy::Ranged(_) | CTy::Ref { .. } => false,
        // Unsized, so never held by value.
        CTy::Slice(_) | CTy::Dyn(_) => false,
        // It owns what it captured.
        CTy::Routine { .. } => true,
        // Reported where the type is laid out.
        CTy::Unknown => false,
        CTy::Named(_) | CTy::Apply(..) | CTy::Shape(..) | CTy::Enum(_) => {
            // Once per distinct type, which may be a part many times over.
            if let Some(&known) = types.layouts.needs_drop.borrow().get(ty) {
                return known;
            }
            let found = match types.expand(ty) {
                Some(CTy::Shape(_, fields)) => fields.iter().any(|(_, t)| inner(t)),
                Some(CTy::Enum(variants)) => {
                    variants.iter().any(|(_, p)| p.as_ref().is_some_and(inner))
                }
                _ => false,
            };
            types
                .layouts
                .needs_drop
                .borrow_mut()
                .insert(ty.clone(), found);
            found
        }
    }
}

fn is_rc(ty: &CTy) -> bool {
    matches!(
        ty,
        CTy::Pointer {
            kind: PointerKind::Rc,
            ..
        }
    )
}

impl<A: MirAlloc> BodyLowerer<'_, '_, A> {
    /// `dest = rc operand`, `ty` being `rc T`.
    pub(super) fn alloc_rc(
        &mut self,
        dest: &Regs,
        ty: &CTy,
        operand: &Operand<A>,
    ) -> Result<(), Unlowered> {
        let CTy::Pointer { inner, .. } = ty else {
            return Err(Unlowered::Rvalue(Built::RcOfType));
        };
        let types = self.types;
        let mem = types.mem(inner).map_err(Unlowered::Type)?;
        let block = self.scratch(1);
        // Before the operand is read, as for a `gc` object: allocating it
        // may collect.
        let traced = types.traced(inner);
        if traced {
            let index = self.driver.gc_types.index(types, Block::Rc, inner)?;
            self.asm
                .emit(Op::GcAlloc, &[Arg::Reg(block), Arg::Imm(i64::from(index))]);
        }
        let scalars = types.layout(inner).map_err(Unlowered::Type)?;
        let value = Regs {
            first: self.scratch(scalars.len()),
            scalars,
        };
        self.assign(&value, operand)?;
        if !traced {
            let size = RC_HEADER + i64::try_from(mem.size).map_err(|_| Unlowered::TooLarge)?;
            self.asm
                .emit(Op::HeapAlloc, &[Arg::Reg(block), Arg::Imm(size)]);
        }
        let one = self.scratch(1);
        self.asm.load(one, 1);
        self.asm.emit(
            Op::MemStoreI64,
            &[Arg::Reg(block), Arg::Imm(0), Arg::Reg(one)],
        );
        self.asm.emit(
            Op::AddrOffset,
            &[Arg::Reg(block), Arg::Reg(block), Arg::Imm(RC_HEADER)],
        );
        self.transfer(Dir::Store, value.first, block, 0, inner)?;
        self.copy(dest.first, block, 1);
        Ok(())
    }

    /// True if the object behind `ty`, a pointer, owns memory: only the
    /// collector frees that, so the object can't stay in the frame.
    pub(super) fn owns_memory(&self, ty: &CTy) -> bool {
        matches!(ty, CTy::Pointer { inner, .. } if needs_drop(self.types, self.driver.index, inner))
    }

    /// Drops the value at `place`, if its type needs it; true if it ran
    /// something.
    pub(super) fn drop_place(&mut self, place: &Place<A>) -> Result<bool, Unlowered> {
        let types = self.types;
        // A closure's value is a reference to the record of its captures:
        // dropping it drops them.
        let env = (self.subst.closure_env.is_some()
            && place.local == LocalId(1)
            && place.projection.is_empty())
        .then(|| place.clone().project(Projection::Deref));
        let place = env.as_ref().unwrap_or(place);
        let ty = place_ty(types, &self.tys, place).0;
        if !needs_drop(types, self.driver.index, &ty) {
            return Ok(false);
        }
        let at = self.place(place)?;
        // An `Int` in a register needs no glue.
        if let (Loc::Regs(r), true) = (at.loc, types.is_int(&ty)) {
            self.asm.emit(Op::IntRelease, &[Arg::Reg(r)]);
            return Ok(true);
        }
        let glue = self.driver.helper(Helper::Drop(ty.clone()))?;
        let window = self.region;
        self.region_size = self.region_size.max(1);
        self.scratch = 1;
        self.call_area.clear();
        match at.loc {
            Loc::Mem { ptr, offset } => self.set_address(window, ptr, offset),
            // The glue takes a pointer, so a value in registers goes to
            // the frame area first.
            Loc::Regs(r) => {
                let mem = types.mem(&ty).map_err(Unlowered::Type)?;
                let slot = self.area_slot(mem);
                types
                    .trace_mem(&ty, slot.unsigned_abs(), &mut self.call_area)
                    .map_err(Unlowered::Type)?;
                self.asm
                    .emit(Op::AddrFrame, &[Arg::Reg(window), Arg::Imm(slot)]);
                self.transfer(Dir::Store, r, window, 0, &ty)?;
            }
        }
        self.asm
            .emit(Op::BrCall, &[Arg::Func(glue), Arg::Reg(window)]);
        self.mark_call();
        self.scratch = 0;
        Ok(true)
    }
}

/// Lowers the drop glue of `ty`.
pub(super) fn lower_glue<A: MirAlloc>(
    driver: &mut Driver<'_, A>,
    instance: &Instance,
    ty: &CTy,
) -> Result<Function, Failure> {
    let types = driver.types;
    let span = types
        .program
        .file(instance.def.file)
        .hir
        .item(instance.def.item)
        .span;
    let mut glue = Glue {
        driver,
        asm: Assembler::new(),
    };
    glue.value(ty).map_err(|what| (span, what))?;
    glue.asm.emit(Op::BrRet, &[]);
    let code = glue
        .asm
        .finish()
        .map_err(|e| (span, Unlowered::Encode(e)))?;
    Ok(Function {
        name: instance.name.clone(),
        code: code.bytes.into_boxed_slice(),
        registers: WINDOW + 1,
        returns: 0,
        params: 1,
        area: 0,
        indirect_result: 0,
        constants: code.constants.into_boxed_slice(),
        tables: code.tables.into_boxed_slice(),
        feedback_slots: 0,
        locations: code.locations.into_boxed_slice(),
        locals: Box::new([]),
        area_locals: Box::new([]),
        // The pointer may be into the frame block, which may move during a
        // call; every other address is worked out from it afresh.
        stack_maps: StackMaps {
            registers: Box::new([Trace::Addr(VALUE)]),
            ..StackMaps::default()
        },
    })
}

/// Drop glue being lowered: `r0` points to the value.
struct Glue<'d, 'a, A: MirAlloc> {
    driver: &'d mut Driver<'a, A>,
    asm: Assembler,
}

impl<'a, A: MirAlloc> Glue<'_, 'a, A> {
    fn types(&self) -> Types<'a> {
        self.driver.types
    }

    /// Calls `function` on the address `offset` bytes into the value.
    fn call_at(&mut self, function: u32, offset: i64) {
        self.asm.emit(
            Op::AddrOffset,
            &[Arg::Reg(WINDOW), Arg::Reg(VALUE), Arg::Imm(offset)],
        );
        self.call(function);
    }

    /// Calls `function`, its parameter already in the window.
    fn call(&mut self, function: u32) {
        self.asm
            .emit(Op::BrCall, &[Arg::Func(function), Arg::Reg(WINDOW)]);
    }

    /// The glue of a part of type `ty`, or `None` if it needs none.
    fn part(&mut self, ty: &CTy) -> Result<Option<u32>, Unlowered> {
        let types = self.types();
        if !needs_drop(types, self.driver.index, ty) {
            return Ok(None);
        }
        self.driver.helper(Helper::Drop(ty.clone())).map(Some)
    }

    /// Drops the value of type `ty` that `r0` points to.
    fn value(&mut self, ty: &CTy) -> Result<(), Unlowered> {
        let types = self.types();
        if types.is_int(ty) {
            self.asm.emit(
                Op::MemLoadI64,
                &[Arg::Reg(T1), Arg::Reg(VALUE), Arg::Imm(0)],
            );
            self.asm.emit(Op::IntRelease, &[Arg::Reg(T1)]);
            return Ok(());
        }
        if let Some(owned) = types.owned(ty) {
            return self.owned(&owned);
        }
        if let CTy::Routine { .. } = ty {
            return self.routine();
        }
        if let Some((def, subst)) = self.driver.index.drop_impl(types, ty) {
            let function = self.driver.request(def, subst)?;
            self.asm
                .emit(Op::MoveReg, &[Arg::Reg(WINDOW), Arg::Reg(VALUE)]);
            self.call(function);
        }
        match ty {
            CTy::Pointer {
                kind: PointerKind::Rc,
                inner,
            } => self.rc(inner),
            CTy::Pointer {
                kind: PointerKind::PinnedGc,
                ..
            } => self.release_root(Op::GcUnpin),
            CTy::Pointer {
                kind: PointerKind::IndirectGc,
                ..
            } => self.release_root(Op::GcRootFree),
            CTy::Tuple(items) => {
                for i in 0..to_u32(items.len()) {
                    let (at, item) = types.mem_element(ty, i).map_err(Unlowered::Type)?;
                    if let Some(f) = self.part(&item)? {
                        self.call_at(f, offset(at)?);
                    }
                }
                Ok(())
            }
            CTy::Array { .. } => self.array(ty),
            _ => match types.expand(ty) {
                Some(CTy::Shape(ShapeKind::Record, fields)) => {
                    for (name, _) in fields.iter() {
                        let (at, field) = types.mem_field(ty, *name).map_err(Unlowered::Type)?;
                        if let Some(f) = self.part(&field)? {
                            self.call_at(f, offset(at)?);
                        }
                    }
                    Ok(())
                }
                Some(CTy::Enum(variants)) => self.variants(ty, variants.len()),
                _ => Ok(()),
            },
        }
    }

    /// Unregisters the root `r0` points to, with `op`.
    fn release_root(&mut self, op: Op) -> Result<(), Unlowered> {
        self.asm.emit(
            Op::MemLoadI64,
            &[Arg::Reg(T1), Arg::Reg(VALUE), Arg::Imm(0)],
        );
        self.asm.emit(op, &[Arg::Reg(T1)]);
        Ok(())
    }

    /// Counts one owner fewer of the `rc` value `r0` points to; once none
    /// is left, drops what it holds and frees its block.
    fn rc(&mut self, inner: &CTy) -> Result<(), Unlowered> {
        let (last, end) = (self.asm.label(), self.asm.label());
        self.asm.emit(
            Op::MemLoadI64,
            &[Arg::Reg(T1), Arg::Reg(VALUE), Arg::Imm(0)],
        );
        self.asm.emit(Op::RcRelease, &[Arg::Reg(T2), Arg::Reg(T1)]);
        self.asm.emit(Op::BrIf, &[Arg::Reg(T2), Arg::Target(last)]);
        self.asm.emit(Op::Br, &[Arg::Target(end)]);
        self.asm.bind(last);
        if let Some(f) = self.part(inner)? {
            // The heap never moves, so `t1` still holds the value after.
            self.asm
                .emit(Op::MoveReg, &[Arg::Reg(WINDOW), Arg::Reg(T1)]);
            self.call(f);
        }
        self.asm.emit(
            Op::AddrOffset,
            &[Arg::Reg(T3), Arg::Reg(T1), Arg::Imm(-RC_HEADER)],
        );
        self.free(T3, inner);
        self.asm.bind(end);
        Ok(())
    }

    /// Frees the block of its own at `ptr`, which held a `held`.
    fn free(&mut self, ptr: u32, held: &CTy) {
        let op = if self.types().traced(held) {
            Op::GcFree
        } else {
            Op::HeapFree
        };
        self.asm.emit(op, &[Arg::Reg(ptr)]);
    }

    /// Drops a routine value: calls the drop slot of its vtable on the
    /// address of its block.
    fn routine(&mut self) -> Result<(), Unlowered> {
        self.load_word(T1, 0);
        self.load_word(T2, WORD);
        self.asm
            .emit(Op::MoveReg, &[Arg::Reg(WINDOW), Arg::Reg(T1)]);
        self.asm.emit(
            Op::BrCallDyn,
            &[
                Arg::Reg(T2),
                Arg::Imm(super::closure::DROP_SLOT),
                Arg::Reg(WINDOW),
                Arg::Imm(1),
            ],
        );
        Ok(())
    }

    /// Drops what a `Box` or `Vec` holds, then frees its block. A `Vec`
    /// that never allocated has no capacity, and frees nothing.
    fn owned(&mut self, owned: &Owned) -> Result<(), Unlowered> {
        match owned {
            Owned::Box(held) => {
                if matches!(held, CTy::Dyn(_)) {
                    return Err(Unlowered::Rvalue(Built::BoxedTraitObject));
                }
                self.load_word(T1, VEC_PTR);
                // Text needs no drop; anything else may.
                if !is_run(held)
                    && let Some(f) = self.part(held)?
                {
                    self.asm
                        .emit(Op::MoveReg, &[Arg::Reg(WINDOW), Arg::Reg(T1)]);
                    self.call(f);
                }
                self.free(T1, held);
            }
            Owned::Vec(item) => {
                if let Some(f) = self.part(item)? {
                    let stride = offset(self.types().mem(item).map_err(Unlowered::Type)?.size)?;
                    self.each_item(f, stride);
                }
                let (free, done) = (self.asm.label(), self.asm.label());
                self.load_word(T2, VEC_CAP);
                self.asm.emit(Op::BrIf, &[Arg::Reg(T2), Arg::Target(free)]);
                self.asm.emit(Op::Br, &[Arg::Target(done)]);
                self.asm.bind(free);
                self.load_word(T3, VEC_PTR);
                self.free(T3, item);
                self.asm.bind(done);
            }
        }
        Ok(())
    }

    /// Calls `f` on each item of the `Vec` `r0` points to, first to last.
    /// The block is on the heap, so its address is read afresh each time
    /// from the `Vec`, which may be in the frame block.
    fn each_item(&mut self, f: u32, stride: i64) {
        let (top, body, end) = (self.asm.label(), self.asm.label(), self.asm.label());
        self.asm.load(T1, 0);
        self.asm.bind(top);
        self.load_word(T2, VEC_LEN);
        self.asm
            .emit(Op::CmpLtU64, &[Arg::Reg(T3), Arg::Reg(T1), Arg::Reg(T2)]);
        self.asm.emit(Op::BrIf, &[Arg::Reg(T3), Arg::Target(body)]);
        self.asm.emit(Op::Br, &[Arg::Target(end)]);
        self.asm.bind(body);
        self.load_word(T2, VEC_PTR);
        self.asm.emit(
            Op::AddrStep,
            &[
                Arg::Reg(WINDOW),
                Arg::Reg(T2),
                Arg::Reg(T1),
                Arg::Imm(stride),
            ],
        );
        self.call(f);
        self.asm.load(T2, 1);
        self.asm
            .emit(Op::MathAddU64, &[Arg::Reg(T1), Arg::Reg(T1), Arg::Reg(T2)]);
        self.asm.emit(Op::BrLoop, &[Arg::Target(top)]);
        self.asm.bind(end);
    }

    /// `dst = memory[r0 + offset]`, a word.
    fn load_word(&mut self, dst: u32, offset: i64) {
        self.asm.emit(
            Op::MemLoadI64,
            &[Arg::Reg(dst), Arg::Reg(VALUE), Arg::Imm(offset)],
        );
    }

    /// Drops the payload of whichever of an enum's `count` variants the
    /// value is.
    fn variants(&mut self, ty: &CTy, count: usize) -> Result<(), Unlowered> {
        let types = self.types();
        let end = self.asm.label();
        let mut cases = Vec::new();
        let mut bodies = Vec::new();
        for index in 0..to_u32(count) {
            let (at, payload) = types.mem_payload(ty, index).map_err(Unlowered::Type)?;
            if let Some(f) = self.part(&payload)? {
                let label = self.asm.label();
                cases.push((u64::from(index), label));
                bodies.push((label, f, offset(at)?));
            }
        }
        if cases.is_empty() {
            return Ok(());
        }
        let value = Loc::Mem {
            ptr: VALUE,
            offset: 0,
        };
        let tag = types.tag(ty).map_err(Unlowered::Type)?;
        // A value that was moved out of is never dropped whole.
        tag.load(&mut self.asm, T1, &value, T2, false)?;
        let table = self.asm.table(cases, end);
        self.asm
            .emit(Op::BrCase, &[Arg::Reg(T1), Arg::Table(table)]);
        for (label, f, at) in bodies {
            self.asm.bind(label);
            self.call_at(f, at);
            self.asm.emit(Op::Br, &[Arg::Target(end)]);
        }
        self.asm.bind(end);
        Ok(())
    }

    /// Drops each element of an array, first to last.
    fn array(&mut self, ty: &CTy) -> Result<(), Unlowered> {
        let types = self.types();
        let array = types.array(ty).map_err(Unlowered::Type)?;
        let Some(f) = self.part(&array.elem)? else {
            return Ok(());
        };
        let stride = offset(array.stride)?;
        let (top, body, end) = (self.asm.label(), self.asm.label(), self.asm.label());
        self.asm.load(T1, 0);
        self.asm.bind(top);
        self.asm.load(T2, array.len);
        self.asm
            .emit(Op::CmpLtU64, &[Arg::Reg(T3), Arg::Reg(T1), Arg::Reg(T2)]);
        self.asm.emit(Op::BrIf, &[Arg::Reg(T3), Arg::Target(body)]);
        self.asm.emit(Op::Br, &[Arg::Target(end)]);
        self.asm.bind(body);
        self.asm.emit(
            Op::AddrStep,
            &[
                Arg::Reg(WINDOW),
                Arg::Reg(VALUE),
                Arg::Reg(T1),
                Arg::Imm(stride),
            ],
        );
        self.call(f);
        self.asm.load(T2, 1);
        self.asm
            .emit(Op::MathAddI64, &[Arg::Reg(T1), Arg::Reg(T1), Arg::Reg(T2)]);
        self.asm.emit(Op::BrLoop, &[Arg::Target(top)]);
        self.asm.bind(end);
        Ok(())
    }
}

/// A byte offset as an immediate.
fn offset(bytes: u64) -> Result<i64, Unlowered> {
    i64::try_from(bytes).map_err(|_| Unlowered::TooLarge)
}

impl Index {
    /// The `drop` of the `Drop` impl for `ty`, and what fills its
    /// parameters, if `ty` has one.
    pub(super) fn drop_impl(
        &self,
        types: Types<'_>,
        ty: &CTy,
    ) -> Option<(cyallo_air::DefId, Subst)> {
        let trait_def = types.analysis.lang.decl(LangDecl::Drop)?;
        let (entry, mut subst) = self.select(types, trait_def, ty, &Subst::default())?;
        let def = self.member_named(types, entry.def, "drop")?;
        subst.self_ty = Some(ty.clone());
        subst.impl_def = Some(entry.def);
        Some((def, subst))
    }
}
