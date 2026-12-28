//! Where a laid-out value holds references, for the stack maps (Q43.14):
//! every reference, not only `gc` pointers, so a task's frame block can
//! move. Each follows a layout of [`super::layout`]: in registers, a
//! reference takes one and a reference to a slice, text or a trait object
//! two, the address first; in memory, the same at the offsets the layout
//! gives. An enum's payload is traced under its tag's value, one case for
//! each variant whose payload holds a reference, and an array's elements
//! by a count and a stride, so an array of plain bytes costs nothing.

use cyallo_hir::hir::{PointerKind, ShapeKind};

use super::cty::{CTy, Types};
use super::layout::{FAT_REF, MAX_DEPTH, TAG, Unlaid, is_fat_ref, sequence};
use super::ops::to_u32;
use super::tag::Tag;
use crate::module::Trace;

/// The registers a reference to an unsized value takes: its address and
/// its length.
const FAT_REF_WORDS: u32 = FAT_REF.len() as u32;

impl Types<'_> {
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
            // A `Vec` and a `Box` are on the heap, which never moves, and so
            // is what a routine value captured.
            _ if self.owned(ty).is_some() => *at += self.width(ty)?,
            CTy::Routine { .. } => *at += self.width(ty)?,
            CTy::Prim(_) | CTy::Ranged(_) => *at += self.width(ty)?,
            CTy::Pointer { kind, .. } => {
                let width = self.width(ty)?;
                out.extend(pointer_trace(*kind, *at));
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
        self.mem_trace_at(ty, offset, out, 0)
    }

    fn mem_trace_at(
        &self,
        ty: &CTy,
        at: u64,
        out: &mut impl Extend<Trace>,
        depth: u32,
    ) -> Result<(), Unlaid> {
        if depth > MAX_DEPTH {
            return Err(self.unlaid(ty));
        }
        let slot = |at: u64| u32::try_from(at).map_err(|_| self.unlaid(ty));
        match ty {
            CTy::Ref { sized: true, .. } => out.extend([Trace::Addr(slot(at)?)]),
            // The address comes first, at the value's own offset.
            _ if is_fat_ref(ty) => out.extend([Trace::Addr(slot(at)?)]),
            CTy::Prim(_) | CTy::Ranged(_) => {}
            CTy::Pointer { kind, .. } => {
                // Laid out first, so a kind not lowered yet is reported.
                self.mem(ty)?;
                out.extend(pointer_trace(*kind, slot(at)?));
            }
            _ if self.owned(ty).is_some() => {}
            CTy::Routine { .. } => {}
            CTy::Tuple(items) => self.fields_at(ty, items.iter(), at, out, depth)?,
            CTy::Array {
                elem,
                len: Some(len),
            } => {
                let mut items = Vec::new();
                self.mem_trace_at(elem, at, &mut items, depth + 1)?;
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
                    self.fields_at(ty, fields.iter().map(|(_, f)| f), at, out, depth)?;
                }
                Some(CTy::Enum(variants)) => {
                    let tag = self.tag(ty)?;
                    let from = slot(at + tag.offset)?;
                    for (value, (_, payload)) in variants.iter().enumerate() {
                        let Some(payload) = payload else { continue };
                        let index = u32::try_from(value).map_err(|_| self.unlaid(ty))?;
                        let (offset, _) = self.mem_payload(ty, index)?;
                        let mut items = Vec::new();
                        self.mem_trace_at(payload, at + offset, &mut items, depth + 1)?;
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
    ) -> Result<(), Unlaid> {
        let mut mems = Vec::new();
        for field in fields.clone() {
            mems.push(self.mem(field)?);
        }
        let mut offsets = Vec::with_capacity(mems.len());
        sequence(mems, &mut offsets).ok_or_else(|| self.unlaid(ty))?;
        for (field, offset) in fields.zip(offsets) {
            self.mem_trace_at(field, at + offset, out, depth + 1)?;
        }
        Ok(())
    }
}

/// How a pointer of kind `kind` in slot `at` is traced: a `gc` object's
/// address is a root, and a `weak gc` one is cleared once its object is
/// gone (Q60.4, Q60.5). An `rc` value is on the heap, which never moves,
/// and holds no plain `gc` pointer (Q60.8); a `pinned gc` object is a
/// root already, but tracing it costs nothing and needs no case; an
/// `indirect gc` is the index of a root, not an address.
fn pointer_trace(kind: PointerKind, at: u32) -> Option<Trace> {
    match kind {
        PointerKind::Gc | PointerKind::FrozenGc | PointerKind::PinnedGc => Some(Trace::Addr(at)),
        PointerKind::WeakGc => Some(Trace::Weak(at)),
        PointerKind::Rc | PointerKind::WeakRc | PointerKind::IndirectGc => None,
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
