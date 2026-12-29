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
//!
//! A `Vec`'s buffer, a `Box`'s block and an `rc` value's are `gc` blocks
//! too where what they hold must be traced ([`super::trace`]). One that
//! isn't belongs to the `gc` object holding it, if one does: no destructor
//! runs for a dead object, so the module lists what each type owns, and the
//! collector frees that with it.

use cyallo_mir::MirAlloc;
use std::collections::HashMap;

use cyallo_mir::mir::{Operand, Place, Projection};

use cyallo_hir::hir::PointerKind;

use super::Unlowered;
use super::body::{BodyLowerer, path_ty, place_ty};
use super::cty::{CTy, Types};
use super::drop::RC_HEADER;
use super::layout::{Unlaid, is_run};
use super::ops::to_u32;
use super::owned::Owned as Memory;
use super::place::{Dir, Loc, Regs, imm};
use super::trace::Leaf;
use super::unlowered::Built;
use crate::encode::Arg;
use crate::module::{GC_HEADER, GcType, Owned, Trace};
use crate::op::Op;

const _: () = assert!(GC_HEADER.is_multiple_of(crate::module::AREA_ALIGN));

/// What a `gc` block holds.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) enum Block {
    /// One value: a `gc` object, or what a `Box` holds.
    One,
    /// A run of values: a `Vec`'s items.
    Run,
    /// An `rc` value, after its counts.
    Rc,
}

/// The lists of what values own, as the module has them.
type OwnedLists = Box<[Box<[Trace]>]>;

/// The list of owned memory that is empty.
pub(super) const OWNS_NOTHING: u32 = 0;

/// The `gc` types found so far, each once, and the lists of what values
/// in memory own outside the `gc` heap.
pub(super) struct GcTypes {
    types: Vec<GcType>,
    index: HashMap<(Block, CTy), u32>,
    /// The first is [`OWNS_NOTHING`].
    owned: Vec<Box<[Trace]>>,
    /// Each type's list, by where from the list's start the value is.
    owned_index: HashMap<(u64, CTy), u32>,
}

impl Default for GcTypes {
    fn default() -> Self {
        Self {
            types: Vec::new(),
            index: HashMap::new(),
            owned: vec![Box::default()],
            owned_index: HashMap::new(),
        }
    }
}

impl GcTypes {
    /// The index of the `gc` type of a block holding `ty`, added if it
    /// isn't yet.
    pub(super) fn index(
        &mut self,
        types: Types<'_>,
        block: Block,
        ty: &CTy,
    ) -> Result<u32, Unlowered> {
        if let Some(&index) = self.index.get(&(block, ty.clone())) {
            return Ok(index);
        }
        let mem = types.mem(ty).map_err(Unlowered::Type)?;
        let at = match block {
            Block::One | Block::Run => 0,
            Block::Rc => RC_HEADER.unsigned_abs(),
        };
        // A payload of no bytes would start where the next block does, and
        // be taken for it.
        let size = u32::try_from(at + mem.size.max(1)).map_err(|_| Unlowered::TooLarge)?;
        // Kept in the module: made once for each type.
        let mut traces = Vec::new();
        types
            .trace_mem(ty, at, &mut traces)
            .map_err(Unlowered::Type)?;
        let owned = self.owned_at(types, ty, at).map_err(Unlowered::Type)?;
        let index = u32::try_from(self.types.len()).map_err(|_| Unlowered::TooLarge)?;
        self.types.push(GcType {
            size,
            run: block == Block::Run,
            traces: traces.into_boxed_slice(),
            owned,
        });
        self.index.insert((block, ty.clone()), index);
        Ok(index)
    }

    /// The list of what a value of type `ty` in memory owns outside the
    /// `gc` heap (Q60.10): what its drop glue would free, but for what the
    /// collector frees by itself.
    pub(super) fn owned(&mut self, types: Types<'_>, ty: &CTy) -> Result<u32, Unlaid> {
        self.owned_at(types, ty, 0)
    }

    fn owned_at(&mut self, types: Types<'_>, ty: &CTy, at: u64) -> Result<u32, Unlaid> {
        if let Some(&index) = self.owned_index.get(&(at, ty.clone())) {
            return Ok(index);
        }
        // Its place is taken first, as the type may contain itself.
        let index = to_u32(self.owned.len());
        self.owned.push(Box::default());
        self.owned_index.insert((at, ty.clone()), index);
        // Kept in the module: made once for each type.
        let mut out = Vec::new();
        let walked = types.walk_mem(ty, at, &mut out, 0, &mut |ty, at| {
            self.owned_leaf(types, ty, at)
        });
        if let Err(why) = walked {
            // The next to ask must fail too, not find the list empty.
            self.owned_index.remove(&(at, ty.clone()));
            return Err(why);
        }
        self.owned[index as usize] = out.into_boxed_slice();
        Ok(index)
    }

    /// What a value of type `ty` in memory at `at` owns through its first
    /// word.
    fn owned_leaf(&mut self, types: Types<'_>, ty: &CTy, at: u32) -> Result<Leaf, Unlaid> {
        let owned = match ty {
            CTy::Prim(_) | CTy::Ranged(_) | CTy::Ref { .. } => None,
            CTy::Routine { .. } => Some(Owned::Routine),
            CTy::Pointer { kind, inner } => match kind {
                PointerKind::Gc
                | PointerKind::FrozenGc
                | PointerKind::WeakGc
                | PointerKind::GcRef
                | PointerKind::FrozenGcRef => None,
                PointerKind::PinnedGc => Some(Owned::Pin),
                PointerKind::IndirectGc => Some(Owned::Root),
                PointerKind::Rc => Some(Owned::Rc {
                    held: self.owned(types, inner)?,
                    traced: types.traced(inner),
                }),
                // Not lowered yet.
                PointerKind::WeakRc => return Err(types.unlaid(ty)),
            },
            _ if types.is_int(ty) => Some(Owned::Int),
            _ => match types.owned(ty) {
                // A `gc` block, which has a list of its own.
                Some(Memory::Vec(held) | Memory::Box(held)) if types.traced(&held) => None,
                Some(Memory::Vec(item)) => Some(Owned::Vec {
                    stride: u32::try_from(types.mem(&item)?.size).map_err(|_| types.unlaid(ty))?,
                    items: self.owned(types, &item)?,
                }),
                // Text owns nothing.
                Some(Memory::Box(held)) if is_run(&held) => Some(Owned::Box { held: OWNS_NOTHING }),
                Some(Memory::Box(held)) => Some(Owned::Box {
                    held: self.owned(types, &held)?,
                }),
                None => return Ok(Leaf::Parts),
            },
        };
        Ok(Leaf::Is(owned.map(|owned| Trace::Owned(at, owned))))
    }

    /// The table and the lists, for the module.
    pub(super) fn into_module(self) -> (Box<[GcType]>, OwnedLists) {
        (self.types.into_boxed_slice(), self.owned.into_boxed_slice())
    }
}

impl<A: MirAlloc> BodyLowerer<'_, '_, A> {
    /// `place = gc operand` or `frozen gc operand`.
    ///
    /// The object is allocated before anything else: `gc.alloc` may
    /// collect, and the stack maps describe the locals, not the scratch
    /// registers that `operand` and what `place` goes through are read
    /// into. Reading those makes no call, so nothing collects in between.
    pub(super) fn assign_gc(
        &mut self,
        place: &Place<A>,
        operand: &Operand<A>,
    ) -> Result<(), Unlowered> {
        let types = self.types;
        let ty = place_ty(types, &self.tys, place).0;
        let CTy::Pointer { inner, .. } = &ty else {
            return Err(Unlowered::Rvalue(Built::GcOfType));
        };
        let index = self.driver.gc_types.index(types, Block::One, inner)?;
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
        let at = self.place(place)?;
        let pointer = Regs {
            first: object,
            scalars: types.layout(&ty).map_err(Unlowered::Type)?,
        };
        match at.loc {
            Loc::Regs(first) => self.copy(first, object, pointer.scalars.len()),
            Loc::Mem { .. } => self.commit(&at, &pointer)?,
        }
        Ok(())
    }

    /// `dest = gc ref place` or `frozen gc ref place` (Q34.5): the object
    /// the last `gc` pointer on the way to `place` points to, then how far
    /// into it `place` is.
    pub(super) fn gc_ref(&mut self, dest: &Regs, place: &Place<A>) -> Result<(), Unlowered> {
        let through = self
            .collected_derefs(place)
            .last()
            .ok_or(Unlowered::Place)?;
        // A `gc ref`'s own first word is the object too.
        let pointer = self.path(place.local, &place.projection[..through])?;
        let object = self.read(&pointer)?.first;
        let at = self.place(place)?;
        let Loc::Mem { ptr, offset } = at.loc else {
            return Err(Unlowered::Place);
        };
        self.set_address(dest.first + 1, ptr, offset);
        self.copy(dest.first, object, 1);
        self.asm.emit(
            Op::MathSubU64,
            &[
                Arg::Reg(dest.first + 1),
                Arg::Reg(dest.first + 1),
                Arg::Reg(dest.first),
            ],
        );
        Ok(())
    }

    /// The positions in `place` of its dereferences of pointers to objects
    /// the collector frees.
    fn collected_derefs<'p>(&'p self, place: &'p Place<A>) -> impl Iterator<Item = usize> + 'p {
        let steps = place.projection.iter().enumerate();
        steps.filter_map(move |(i, step)| {
            if *step != Projection::Deref {
                return None;
            }
            let from = &self.tys[place.local.index()];
            let (ty, _) = path_ty(self.types, from, &place.projection[..i]);
            matches!(
                ty,
                CTy::Pointer {
                    kind: PointerKind::Gc
                        | PointerKind::FrozenGc
                        | PointerKind::GcRef
                        | PointerKind::FrozenGcRef,
                    ..
                }
            )
            .then_some(i)
        })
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
