//! Where a laid-out value holds references, for the stack maps (Q43.14):
//! every reference, not only `gc` pointers, so a task's frame block can
//! move. Each follows a layout of [`super::layout`]: in registers, a
//! reference takes one and a reference to a slice, text or a trait object
//! two, the address first; in memory, the same at the offsets the layout
//! gives. An enum's payload is traced under its tag's value, one case for
//! each variant whose payload holds a reference, and an array's elements
//! by a count and a stride, so an array of plain bytes costs nothing.
//!
//! The same walk over a layout in memory finds what a value owns outside
//! the `gc` heap ([`super::gc::GcTypes`]).
//!
//! **Which memory is traced** ([`Types::traced`]) follows from what it
//! holds: a `Vec`'s buffer, a `Box`'s block or an `rc` value's is a `gc`
//! block exactly when a value in it holds a `gc` or `weak gc` pointer, or
//! memory that is itself traced. The pointer to it is then traced as one to
//! a `gc` object is, wherever it is kept, so whatever it leads to is found
//! (Q60.9).

use cyallo_hir::hir::{PointerKind, ShapeKind};

use super::cty::{CTy, Types};
use super::layout::{FAT_REF, MAX_DEPTH, TAG, Unlaid, is_fat_ref, sequence};
use super::ops::to_u32;
use super::owned::Owned;
use super::tag::Tag;
use crate::module::Trace;

/// The registers a reference to an unsized value takes: its address and
/// its length.
const FAT_REF_WORDS: u32 = FAT_REF.len() as u32;

/// What a walk over a layout does at a value.
pub(super) enum Leaf {
    /// Goes into its parts.
    Parts,
    /// Stops there, with what it is traced as, if anything.
    Is(Option<Trace>),
}

impl Types<'_> {
    /// True if memory of its own holding a value of type `held` is a `gc`
    /// block, which the collector traces: `held` holds, itself or in owned
    /// memory it points to, a `gc`, `frozen gc` or `weak gc` pointer.
    pub(super) fn traced(&self, held: &CTy) -> bool {
        self.traced_at(held, 0)
    }

    fn traced_at(&self, ty: &CTy, depth: u32) -> bool {
        // Tracing what needs none is safe, so past the limit it is.
        if depth > MAX_DEPTH {
            self.layouts.traced.cut.set(true);
            return true;
        }
        let inner = |t: &CTy| self.traced_at(t, depth + 1);
        match ty {
            CTy::Pointer { kind, inner: held } => match kind {
                PointerKind::Gc
                | PointerKind::FrozenGc
                | PointerKind::WeakGc
                | PointerKind::GcRef
                | PointerKind::FrozenGcRef => true,
                // Roots, registered apart.
                PointerKind::PinnedGc | PointerKind::IndirectGc => false,
                PointerKind::Rc | PointerKind::WeakRc => self.traced_named(held, depth),
            },
            CTy::Tuple(items) => items.iter().any(inner),
            CTy::Array { elem, .. } | CTy::Slice(elem) => inner(elem),
            // What a reference refers to has an owner that keeps it, and
            // what a closure captured is never traced: one that captures a
            // `gc` pointer isn't lowered.
            CTy::Prim(_) | CTy::Ranged(_) | CTy::Ref { .. } | CTy::Routine { .. } => false,
            // No owned value becomes a trait object, and a type not known
            // is reported where it is laid out.
            CTy::Dyn(_) | CTy::Unknown => false,
            CTy::Named(_) | CTy::Apply(..) | CTy::Shape(..) | CTy::Enum(_) => {
                self.traced_named(ty, depth)
            }
        }
    }

    /// As [`Self::traced_at`], for a type that may contain itself, or be a
    /// part many times over: a search of everything the outermost type
    /// holds, each type once. One met before has shown nothing traced yet,
    /// or is still being looked into, so a "no" is final once the whole
    /// search ends, for every type in it. A "yes" is final at once, but
    /// for one the depth limit gave, which is only the outermost type's: a
    /// type inside asked by itself may say no.
    fn traced_named(&self, ty: &CTy, depth: u32) -> bool {
        let traced = &self.layouts.traced;
        if let Some(&known) = traced.known.borrow().get(ty) {
            return known;
        }
        let outermost = traced.seen.borrow().is_empty();
        if !traced.seen.borrow_mut().insert(ty.clone()) {
            return false;
        }
        let inner = |t: &CTy| self.traced_at(t, depth + 1);
        let found = match self.owned(ty) {
            Some(Owned::Vec(held) | Owned::Box(held)) => inner(&held),
            None => match self.expand(ty) {
                Some(CTy::Shape(_, fields)) => fields.iter().any(|(_, t)| inner(t)),
                Some(CTy::Enum(variants)) => {
                    variants.iter().any(|(_, p)| p.as_ref().is_some_and(inner))
                }
                Some(other) => inner(&other),
                None if matches!(ty, CTy::Named(_) | CTy::Apply(..)) => true,
                None => inner(ty),
            },
        };
        let mut known = traced.known.borrow_mut();
        if found && (outermost || !traced.cut.get()) {
            known.insert(ty.clone(), true);
        }
        if outermost {
            let mut seen = traced.seen.borrow_mut();
            known.extend(seen.drain().filter(|_| !found).map(|ty| (ty, false)));
            traced.cut.set(false);
        }
        found
    }

    /// Adds to `out` where a value of type `ty`, in registers from
    /// `first`, holds references.
    pub fn trace_regs(
        &self,
        ty: &CTy,
        first: u32,
        out: &mut impl Extend<Trace>,
    ) -> Result<(), Unlaid> {
        let mut at = first;
        self.regs_at(ty, &mut at, out, 0)
    }

    fn regs_at(
        &self,
        ty: &CTy,
        at: &mut u32,
        out: &mut impl Extend<Trace>,
        depth: u32,
    ) -> Result<(), Unlaid> {
        if depth > MAX_DEPTH {
            return Err(self.unlaid(ty));
        }
        match ty {
            CTy::Tuple(items) => {
                for item in items.iter() {
                    self.regs_at(item, at, out, depth + 1)?;
                }
            }
            CTy::Ref { sized: true, .. } => {
                out.extend([Trace::Addr(*at)]);
                *at += 1;
            }
            _ if is_fat_ref(ty) => {
                out.extend([Trace::Addr(*at)]);
                *at += FAT_REF_WORDS;
            }
            // What a routine value captured is on the heap, which never
            // moves, and is never traced.
            _ if let Some(Owned::Vec(held) | Owned::Box(held)) = self.owned(ty) => {
                if self.traced(&held) {
                    out.extend([Trace::Addr(*at)]);
                }
                *at += self.width(ty)?;
            }
            CTy::Routine { .. } => *at += self.width(ty)?,
            CTy::Prim(_) | CTy::Ranged(_) => *at += self.width(ty)?,
            CTy::Pointer { kind, inner } => {
                let width = self.width(ty)?;
                out.extend(self.pointer_trace(*kind, inner, *at));
                *at += width;
            }
            _ => match self.expand(ty) {
                Some(CTy::Shape(ShapeKind::Record, fields)) => {
                    for (_, field) in fields.iter() {
                        self.regs_at(field, at, out, depth + 1)?;
                    }
                }
                Some(CTy::Enum(variants)) => {
                    let first = *at;
                    let tag = self.tag(ty)?;
                    let slot = first + tag.register.ok_or_else(|| self.unlaid(ty))?;
                    for (value, (_, payload)) in variants.iter().enumerate() {
                        let Some(payload) = payload else { continue };
                        let index = u32::try_from(value).map_err(|_| self.unlaid(ty))?;
                        let (offset, _) = self.payload(ty, index)?;
                        let mut items = Vec::new();
                        let mut inner = first + to_u32(offset);
                        self.regs_at(payload, &mut inner, &mut items, depth + 1)?;
                        push_case(out, tag, (slot, index), items);
                    }
                    *at += self.width(ty)?;
                }
                _ => return Err(self.unlaid(ty)),
            },
        }
        Ok(())
    }

    /// How many registers a value of type `ty` takes.
    fn width(&self, ty: &CTy) -> Result<u32, Unlaid> {
        let width = self.layout(ty)?.len();
        u32::try_from(width).map_err(|_| self.unlaid(ty))
    }

    /// Adds to `out` where a value of type `ty`, in memory from byte
    /// `offset`, holds references.
    pub fn trace_mem(
        &self,
        ty: &CTy,
        offset: u64,
        out: &mut impl Extend<Trace>,
    ) -> Result<(), Unlaid> {
        self.walk_mem(ty, offset, out, 0, &mut |ty, at| {
            match self.reference(ty, at)? {
                // Not gone into, as it may be a part many times over.
                Leaf::Parts if !self.refers(ty, 0) => Ok(Leaf::Is(None)),
                leaf => Ok(leaf),
            }
        })
    }

    /// What a value of type `ty` in memory at `at` is traced as.
    fn reference(&self, ty: &CTy, at: u32) -> Result<Leaf, Unlaid> {
        Ok(Leaf::Is(match ty {
            // A fat one's address comes first, at the value's own offset.
            CTy::Ref { .. } => {
                self.mem(ty)?;
                Some(Trace::Addr(at))
            }
            CTy::Pointer { kind, inner } => {
                // Laid out first, so a kind not lowered yet is reported.
                self.mem(ty)?;
                self.pointer_trace(*kind, inner, at)
            }
            CTy::Prim(_) | CTy::Ranged(_) | CTy::Routine { .. } => None,
            _ => match self.owned(ty) {
                Some(Owned::Vec(held) | Owned::Box(held)) => {
                    self.traced(&held).then_some(Trace::Addr(at))
                }
                None => return Ok(Leaf::Parts),
            },
        }))
    }

    /// True if a value of type `ty` holds something [`Self::reference`]
    /// traces, or may: past the depth limit, or in a type not known.
    fn refers(&self, ty: &CTy, depth: u32) -> bool {
        if depth > MAX_DEPTH {
            return true;
        }
        match self.reference(ty, 0) {
            Ok(Leaf::Is(trace)) => return trace.is_some(),
            Ok(Leaf::Parts) => {}
            Err(_) => return true,
        }
        if let Some(&known) = self.layouts.refers.borrow().get(ty) {
            return known;
        }
        let inner = |t: &CTy| self.refers(t, depth + 1);
        let found = match ty {
            CTy::Tuple(items) => items.iter().any(inner),
            CTy::Array { elem, .. } => inner(elem),
            _ => match self.expand(ty) {
                Some(CTy::Shape(ShapeKind::Record, fields)) => fields.iter().any(|(_, t)| inner(t)),
                Some(CTy::Enum(variants)) => {
                    variants.iter().any(|(_, p)| p.as_ref().is_some_and(inner))
                }
                _ => true,
            },
        };
        self.layouts.refers.borrow_mut().insert(ty.clone(), found);
        found
    }

    /// Adds to `out` what `leaf` says of a value of type `ty` in memory
    /// from byte `at`, and of its parts where it says to go into them.
    pub(super) fn walk_mem(
        &self,
        ty: &CTy,
        at: u64,
        out: &mut impl Extend<Trace>,
        depth: u32,
        leaf: &mut dyn FnMut(&CTy, u32) -> Result<Leaf, Unlaid>,
    ) -> Result<(), Unlaid> {
        if depth > MAX_DEPTH {
            return Err(self.unlaid(ty));
        }
        let slot = |at: u64| u32::try_from(at).map_err(|_| self.unlaid(ty));
        if let Leaf::Is(trace) = leaf(ty, slot(at)?)? {
            out.extend(trace);
            return Ok(());
        }
        match ty {
            CTy::Tuple(items) => self.fields_at(ty, items.iter(), at, out, depth, leaf)?,
            CTy::Array {
                elem,
                len: Some(len),
            } => {
                let mut items = Vec::new();
                self.walk_mem(elem, at, &mut items, depth + 1, leaf)?;
                if !items.is_empty() {
                    out.extend([Trace::Repeat {
                        count: u32::try_from(*len).map_err(|_| self.unlaid(ty))?,
                        stride: slot(self.mem(elem)?.size)?,
                        items: items.into_boxed_slice(),
                    }]);
                }
            }
            _ => match self.expand(ty) {
                Some(CTy::Shape(ShapeKind::Record, fields)) => {
                    self.fields_at(ty, fields.iter().map(|(_, f)| f), at, out, depth, leaf)?;
                }
                Some(CTy::Enum(variants)) => {
                    let tag = self.tag(ty)?;
                    let from = slot(at + tag.offset)?;
                    for (value, (_, payload)) in variants.iter().enumerate() {
                        let Some(payload) = payload else { continue };
                        let index = u32::try_from(value).map_err(|_| self.unlaid(ty))?;
                        let (offset, _) = self.mem_payload(ty, index)?;
                        let mut items = Vec::new();
                        self.walk_mem(payload, at + offset, &mut items, depth + 1, leaf)?;
                        push_case(out, tag, (from, index), items);
                    }
                }
                _ => return Err(self.unlaid(ty)),
            },
        }
        Ok(())
    }

    /// Traces fields laid out one after another from `at`.
    fn fields_at<'t>(
        &self,
        ty: &CTy,
        fields: impl Iterator<Item = &'t CTy> + Clone,
        at: u64,
        out: &mut impl Extend<Trace>,
        depth: u32,
        leaf: &mut dyn FnMut(&CTy, u32) -> Result<Leaf, Unlaid>,
    ) -> Result<(), Unlaid> {
        let mut mems = Vec::new();
        for field in fields.clone() {
            mems.push(self.mem(field)?);
        }
        let mut offsets = Vec::with_capacity(mems.len());
        sequence(mems, &mut offsets).ok_or_else(|| self.unlaid(ty))?;
        for (field, offset) in fields.zip(offsets) {
            self.walk_mem(field, at + offset, out, depth + 1, leaf)?;
        }
        Ok(())
    }

    /// How a pointer of kind `kind` to a `held` in slot `at` is traced: a
    /// `gc` object's address is a root, and a `weak gc` one is cleared once
    /// its object is gone (Q60.4, Q60.5). An `rc` value's is one if its
    /// block is traced; a `pinned gc` object is a root already, but tracing
    /// it costs nothing and needs no case; an `indirect gc` is the index of
    /// a root, not an address.
    fn pointer_trace(&self, kind: PointerKind, held: &CTy, at: u32) -> Option<Trace> {
        match kind {
            // A `gc ref`'s first word is its object's address; the offset
            // beside it is no reference.
            PointerKind::Gc
            | PointerKind::FrozenGc
            | PointerKind::PinnedGc
            | PointerKind::GcRef
            | PointerKind::FrozenGcRef => Some(Trace::Addr(at)),
            PointerKind::WeakGc => Some(Trace::Weak(at)),
            PointerKind::Rc | PointerKind::WeakRc => self.traced(held).then_some(Trace::Addr(at)),
            PointerKind::IndirectGc => None,
        }
    }
}

/// Adds the case of variant `index` of an enum whose tag is in slot
/// `slot`, if its payload holds a reference.
fn push_case(out: &mut impl Extend<Trace>, tag: Tag, (slot, index): (u32, u32), items: Vec<Trace>) {
    if !items.is_empty() {
        out.extend([tag.trace(slot, index, items.into_boxed_slice())]);
    }
}

/// A tag of its own, as an enum's trace reads it, is laid out as this, in registers and,
/// in 8 bytes, in memory.
const _: () = assert!(TAG.bytes() == crate::module::SLOT_BYTES as u64);
