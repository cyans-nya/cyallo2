//! `gc` values (Q60): the module's table of `gc` types, and allocating an
//! object.
//!
//! A `gc` value is a pointer to its payload, which follows a header of
//! [`GC_HEADER`] bytes holding the index of its type in the table. The
//! type says how big the payload is and where it holds `gc` pointers, so
//! the collector can trace it. `gc x` and `frozen gc x` allocate with
//! `gc.alloc`, which may collect, then move `x` in. An object that never
//! leaves its body ([`super::escape`]) lies in the frame area instead,
//! with no header.

use cyallo_mir::MirAlloc;
use std::collections::HashMap;

use cyallo_mir::mir::Operand;

use cyallo_hir::hir::PointerKind;

use super::Unlowered;
use super::body::BodyLowerer;
use super::cty::{CTy, Types};
use super::layout::MAX_DEPTH;
use super::place::{Dir, Regs, imm};
use super::unlowered::Built;
use crate::encode::Arg;
use crate::module::{GC_HEADER, GcType};
use crate::op::Op;

const _: () = assert!(GC_HEADER.is_multiple_of(crate::module::AREA_ALIGN));

/// The `gc` types found so far, each once.
#[derive(Default)]
pub(super) struct GcTypes {
    types: Vec<GcType>,
    index: HashMap<CTy, u32>,
}

impl GcTypes {
    /// The index of the `gc` type of objects holding a `ty`, added if it
    /// isn't yet.
    pub(super) fn index(&mut self, types: Types<'_>, ty: &CTy) -> Result<u32, Unlowered> {
        if let Some(&index) = self.index.get(ty) {
            return Ok(index);
        }
        let mem = types.mem(ty).map_err(Unlowered::Type)?;
        let size = u32::try_from(mem.size).map_err(|_| Unlowered::TooLarge)?;
        // Kept in the module: made once for each type.
        let mut traces = Vec::new();
        types
            .trace_mem(ty, 0, &mut traces)
            .map_err(Unlowered::Type)?;
        let index = u32::try_from(self.types.len()).map_err(|_| Unlowered::TooLarge)?;
        self.types.push(GcType {
            size,
            traces: traces.into_boxed_slice(),
        });
        self.index.insert(ty.clone(), index);
        Ok(index)
    }

    /// The table, for the module.
    pub(super) fn into_module(self) -> Box<[GcType]> {
        self.types.into_boxed_slice()
    }
}

/// Fails with [`Unlowered::GcOutsideGc`] if a value of type `ty` holds a
/// plain `gc` pointer, for memory the collector doesn't trace: the
/// checker rejects a type written so (Q60.8), and this catches a generic
/// parameter filled with one.
pub(super) fn not_in_heap(types: Types<'_>, ty: &CTy) -> Result<(), Unlowered> {
    if holds_gc(types, ty, 0) {
        return Err(Unlowered::GcOutsideGc(types.show(ty)));
    }
    Ok(())
}

/// True if a value of type `ty` holds, itself and not behind other owned
/// memory, a `gc` pointer the collector must find: a strong or weak one.
/// Past the depth limit, true: that can only reject more.
fn holds_gc(types: Types<'_>, ty: &CTy, depth: u32) -> bool {
    if depth > MAX_DEPTH {
        return true;
    }
    let inner = |t: &CTy| holds_gc(types, t, depth + 1);
    match ty {
        CTy::Pointer { kind, .. } => match kind {
            PointerKind::Gc | PointerKind::FrozenGc | PointerKind::WeakGc => true,
            // A root registered apart, or memory of its own.
            PointerKind::PinnedGc
            | PointerKind::IndirectGc
            | PointerKind::Rc
            | PointerKind::WeakRc => false,
        },
        CTy::Tuple(items) => items.iter().any(inner),
        CTy::Array { elem, .. } | CTy::Slice(elem) => inner(elem),
        // What a reference, a routine value or a trait object points to
        // was checked where it was put in memory of its own, if anywhere.
        CTy::Prim(_) | CTy::Ranged(_) | CTy::Ref { .. } | CTy::Routine { .. } | CTy::Dyn(_) => {
            false
        }
        // Reported where the type is laid out.
        CTy::Unknown => false,
        CTy::Named(_) | CTy::Apply(..) | CTy::Shape(..) | CTy::Enum(_) => {
            // A `Vec`'s or `Box`'s items are in memory of their own.
            if types.owned(ty).is_some() {
                return false;
            }
            match types.expand(ty) {
                Some(CTy::Shape(_, fields)) => fields.iter().any(|(_, t)| inner(t)),
                Some(CTy::Enum(variants)) => {
                    variants.iter().any(|(_, p)| p.as_ref().is_some_and(inner))
                }
                Some(other) => inner(&other),
                // Not known what it holds, so it may: that only rejects
                // more.
                None => true,
            }
        }
    }
}

impl<A: MirAlloc> BodyLowerer<'_, '_, A> {
    /// `dest = gc operand` or `frozen gc operand`, `ty` being the pointer.
    ///
    /// The object is allocated before `operand` is read into registers:
    /// `gc.alloc` may collect, and the stack maps describe the locals,
    /// not the scratch registers a value passes through. Reading an
    /// operand makes no call, so nothing collects in between.
    pub(super) fn alloc_gc(
        &mut self,
        dest: &Regs,
        ty: &CTy,
        operand: &Operand<A>,
    ) -> Result<(), Unlowered> {
        let CTy::Pointer { inner, .. } = ty else {
            return Err(Unlowered::Rvalue(Built::GcOfType));
        };
        let types = self.types;
        let index = self.driver.gc_types.index(types, inner)?;
        let object = self.scratch(1);
        self.asm
            .emit(Op::GcAlloc, &[Arg::Reg(object), Arg::Imm(i64::from(index))]);
        let scalars = types.layout(inner).map_err(Unlowered::Type)?;
        let value = Regs {
            first: self.scratch(scalars.len()),
            scalars,
        };
        self.assign(&value, operand)?;
        self.transfer(Dir::Store, value.first, object, 0, inner)?;
        self.copy(dest.first, object, 1);
        Ok(())
    }

    /// `dest = gc operand` or `frozen gc operand` for an object that stays
    /// in the frame, in a slot of its own.
    pub(super) fn gc_in_frame(
        &mut self,
        dest: &Regs,
        ty: &CTy,
        operand: &Operand<A>,
    ) -> Result<(), Unlowered> {
        let CTy::Pointer { inner, .. } = ty else {
            return Err(Unlowered::Rvalue(Built::GcOfType));
        };
        let types = self.types;
        let mem = types.mem(inner).map_err(Unlowered::Type)?;
        let slot = self.object_next.next_multiple_of(mem.align);
        self.object_next = slot.checked_add(mem.size).ok_or(Unlowered::TooLarge)?;
        types
            .trace_mem(inner, slot, &mut self.object_traces)
            .map_err(Unlowered::Type)?;
        // Read whole before the slot is written: it may be read from the
        // object that is there.
        let scalars = types.layout(inner).map_err(Unlowered::Type)?;
        let value = Regs {
            first: self.scratch(scalars.len()),
            scalars,
        };
        self.assign(&value, operand)?;
        let object = self.scratch(1);
        self.asm
            .emit(Op::AddrFrame, &[Arg::Reg(object), Arg::Imm(imm(slot))]);
        self.transfer(Dir::Store, value.first, object, 0, inner)?;
        self.copy(dest.first, object, 1);
        Ok(())
    }
}
