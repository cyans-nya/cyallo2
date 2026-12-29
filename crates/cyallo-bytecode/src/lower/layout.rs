//! How a value is laid out in scalar registers (Q39.7): a primitive takes
//! one, a tuple or record one per scalar it holds, in order, a reference
//! one (an address in the frame area), and `()` none.
//!
//! An enum takes a tag, its variant's position, then as many registers as
//! its largest payload needs; each variant lays its payload out from the
//! first of them, as WebAssembly's multi-value results would (*Assumed*, a
//! reading of Q39.7). One whose tag can be in its payload is laid out as
//! that payload alone ([`super::tag`]).
//!
//! A value in the frame area has a layout in bytes too, as C lays a
//! struct out: each scalar at its own width and alignment, the fields of a
//! tuple or record in order with padding between, an array's elements one
//! after another, and an enum's tag, if it has one of its own, in 8 bytes
//! followed by the payload of whichever variant it is. An array has no register layout, only this.
//! What doesn't lay out yet (slices, pointers, routine values) is reported
//! as not lowered. Where a layout holds references is in [`super::trace`].

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::fmt;
use std::sync::Arc;

use cyallo_air::prim::{Prim, PrimClass};
use cyallo_lexer::Symbol;

use cyallo_hir::hir::{PointerKind, ShapeKind};

use super::cty::{CTy, Types};
use super::tag::Tags;
use super::unused::Unused;

/// A value's registers, shared: each distinct list is made once per
/// lowering, by [`Layouts`].
pub type Scalars = Arc<[Scalar]>;

/// The register layouts worked out so far, by type, and every distinct
/// list of registers: made once per lowering, so asking again for a
/// layout, or for a fixed list as [`FAT_REF`], allocates nothing.
#[derive(Default)]
pub struct Layouts {
    by_type: RefCell<HashMap<CTy, Scalars>>,
    /// How each type with parts lies in memory.
    in_memory: RefCell<HashMap<CTy, Mem>>,
    lists: RefCell<HashSet<Scalars>>,
    /// Where each enum says which variant it is.
    pub(super) tags: Tags,
    /// Which types make the memory that holds them traced.
    pub(super) traced: Traced,
    /// Whether a value of each type with parts holds what a stack map
    /// traces.
    pub(super) refers: RefCell<HashMap<CTy, bool>>,
    /// The unused values of each named or built type.
    pub(super) unused: RefCell<HashMap<CTy, Option<Unused>>>,
    /// Whether dropping each named or built type does anything.
    pub(super) needs_drop: RefCell<HashMap<CTy, bool>>,
    /// The associated `const`s being worked out, each by the `impl` it is
    /// read from, so one whose value asks for itself is passed over.
    pub projecting: RefCell<Vec<(cyallo_air::DefId, CTy, Symbol)>>,
}

/// The answers of [`Types::traced`] so far.
#[derive(Default)]
pub(super) struct Traced {
    pub(super) known: RefCell<HashMap<CTy, bool>>,
    /// The types the search now running has looked into; empty when none
    /// runs.
    pub(super) seen: RefCell<HashSet<CTy>>,
    /// True once the depth limit answered for one of those.
    pub(super) cut: Cell<bool>,
}

impl Layouts {
    /// The shared list `scalars`.
    pub fn list(&self, scalars: &[Scalar]) -> Scalars {
        if let Some(known) = self.lists.borrow().get(scalars) {
            return known.clone();
        }
        let list: Scalars = scalars.into();
        self.lists.borrow_mut().insert(list.clone());
        list
    }
}

/// What one register holds.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Scalar {
    I8,
    I16,
    I32,
    I64,
    U8,
    U16,
    U32,
    U64,
    Bool,
    Char,
    F32,
    F64,
    /// An address, or an enum's payload register whose meaning depends on
    /// the variant.
    Word,
    /// A `core::Int`: a small integer, odd, or a pointer to a bigger one
    /// (Q44.7).
    Int,
}

impl Scalar {
    /// The register a primitive takes, from its class and width; `None`
    /// for one that has no single register (text, `type`, `never` and the
    /// 128-bit integers).
    pub fn of(p: Prim) -> Option<Self> {
        Some(match (p.class(), p.bits()) {
            (PrimClass::Bool, _) => Self::Bool,
            (PrimClass::Char, _) => Self::Char,
            (PrimClass::Signed, 8) => Self::I8,
            (PrimClass::Signed, 16) => Self::I16,
            (PrimClass::Signed, 32) => Self::I32,
            (PrimClass::Signed, 64) => Self::I64,
            (PrimClass::Unsigned, 8) => Self::U8,
            (PrimClass::Unsigned, 16) => Self::U16,
            (PrimClass::Unsigned, 32) => Self::U32,
            (PrimClass::Unsigned, 64) => Self::U64,
            (PrimClass::Float, 32) => Self::F32,
            (PrimClass::Float, 64) => Self::F64,
            _ => return None,
        })
    }

    /// True for a signed integer.
    pub fn signed(self) -> bool {
        matches!(self, Self::I8 | Self::I16 | Self::I32 | Self::I64)
    }

    /// True for a float.
    pub fn float(self) -> bool {
        matches!(self, Self::F32 | Self::F64)
    }

    /// The bytes it takes in memory, which is also its alignment.
    pub const fn bytes(self) -> u64 {
        match self {
            Self::Bool | Self::I8 | Self::U8 => 1,
            Self::I16 | Self::U16 => 2,
            Self::I32 | Self::U32 | Self::Char | Self::F32 => 4,
            Self::I64 | Self::U64 | Self::F64 | Self::Word | Self::Int => 8,
        }
    }

    /// The width in bits.
    pub fn bits(self) -> u32 {
        match self {
            Self::Bool => 1,
            Self::I8 | Self::U8 => 8,
            Self::I16 | Self::U16 => 16,
            Self::I32 | Self::U32 | Self::Char | Self::F32 => 32,
            Self::I64 | Self::U64 | Self::F64 | Self::Word | Self::Int => 64,
        }
    }

    /// `value`, cut to this type's width and sign- or zero-extended, as
    /// a register holds it.
    pub fn normalize(self, value: u64) -> u64 {
        let bits = self.bits();
        if bits >= u64::BITS || self.float() {
            return value;
        }
        let low = value & ((1u64 << bits) - 1);
        if self.signed() && low >> (bits - 1) == 1 {
            low | !((1u64 << bits) - 1)
        } else {
            low
        }
    }
}

/// A type the lowering can't lay out yet.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Unlaid {
    /// The type, as Cyallo writes it.
    pub ty: String,
}

impl fmt::Display for Unlaid {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "a value of type `{}`", self.ty)
    }
}

/// How deeply types nest before the layout gives up.
pub(super) const MAX_DEPTH: u32 = 64;

/// The biggest value, in bytes, that lowering lays out. A type can hold
/// another many times over, at each of its levels, so its size may be far
/// past what any machine has.
const MAX_VALUE_BYTES: u64 = 1 << 32;

/// The biggest value, in bytes, that is held in registers. A bigger one
/// lives in the frame's area.
const MAX_REGISTER_VALUE_BYTES: u64 = 1 << 16;

/// The register an enum's tag takes. Where it is, [`super::tag`] says.
pub(super) const TAG: Scalar = Scalar::U64;

/// A reference to a slice, `&[]T`, or to text, `&utf8`: the address of
/// its first unit, then how many there are (Q39.7).
pub const FAT_REF: [Scalar; 2] = [Scalar::Word, Scalar::Word];

/// True if `ty` is a reference that holds a length beside its address:
/// to a slice or to text.
pub fn is_fat_ref(ty: &CTy) -> bool {
    matches!(ty, CTy::Ref { inner, sized: false, .. } if is_run(inner) || matches!(**inner, CTy::Dyn(_)))
}

/// True if `ty` is a `gc ref` or `frozen gc ref` (Q34.5): the address of
/// an object, which the collector traces, then a byte offset into it.
pub fn is_gc_ref(ty: &CTy) -> bool {
    matches!(ty, CTy::Pointer { kind, .. } if kind.is_gc_ref())
}

/// True if `ty` is a run of units whose length a reference holds: a
/// slice, `utf8` or `utf16`.
pub fn is_run(ty: &CTy) -> bool {
    matches!(ty, CTy::Slice(_) | CTy::Prim(Prim::Utf8 | Prim::Utf16))
}

/// How a value lies in memory.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Mem {
    /// Its size in bytes, a multiple of its alignment.
    pub size: u64,
    /// Its alignment in bytes.
    pub align: u64,
}

impl Mem {
    /// Nothing: `()` and `never`.
    pub(super) const EMPTY: Mem = Mem { size: 0, align: 1 };

    fn scalar(scalar: Scalar) -> Mem {
        Mem {
            size: scalar.bytes(),
            align: scalar.bytes(),
        }
    }
}

/// Fields laid out one after another: where each starts, and the whole.
pub(super) fn sequence(
    fields: impl IntoIterator<Item = Mem>,
    offsets: &mut impl Extend<u64>,
) -> Option<Mem> {
    let (mut end, mut align) = (0u64, 1u64);
    for field in fields {
        let at = end.checked_next_multiple_of(field.align)?;
        offsets.extend([at]);
        end = at.checked_add(field.size)?;
        align = align.max(field.align);
    }
    Some(Mem {
        size: end.checked_next_multiple_of(align)?,
        align,
    })
}

/// An array type's element, its length and how far apart elements are.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ArrayLayout {
    /// The element type.
    pub elem: CTy,
    /// How many elements.
    pub len: u64,
    /// The bytes from one element to the next.
    pub stride: u64,
}

impl Types<'_> {
    pub(super) fn unlaid(&self, ty: &CTy) -> Unlaid {
        Unlaid { ty: self.show(ty) }
    }

    /// The registers a value of type `ty` takes.
    pub fn layout(&self, ty: &CTy) -> Result<Scalars, Unlaid> {
        if let Some(known) = self.layouts.by_type.borrow().get(ty) {
            return Ok(known.clone());
        }
        // Once per distinct type.
        let mut out = Vec::new();
        self.lay(ty, &mut out, 0)?;
        let list = self.layouts.list(&out);
        self.layouts
            .by_type
            .borrow_mut()
            .insert(ty.clone(), list.clone());
        Ok(list)
    }

    pub(super) fn lay(
        &self,
        ty: &CTy,
        out: &mut impl Extend<Scalar>,
        depth: u32,
    ) -> Result<(), Unlaid> {
        if depth > MAX_DEPTH
            || self
                .mem_at(ty, depth)
                .is_ok_and(|mem| mem.size > MAX_REGISTER_VALUE_BYTES)
        {
            return Err(self.unlaid(ty));
        }
        match ty {
            CTy::Prim(Prim::Never) => {}
            // A type value, run while checking (Q44.8).
            CTy::Prim(Prim::Type | Prim::Constraint) if self.checking => out.extend([Scalar::Word]),
            CTy::Prim(p) => out.extend([Scalar::of(*p).ok_or_else(|| self.unlaid(ty))?]),
            CTy::Ranged(range) => {
                out.extend([Scalar::of(range.base()).ok_or_else(|| self.unlaid(ty))?]);
            }
            CTy::Tuple(items) => {
                for item in items.iter() {
                    self.lay(item, out, depth + 1)?;
                }
            }
            CTy::Ref { sized: true, .. } => out.extend([Scalar::Word]),
            _ if is_word_pointer(ty) => out.extend([Scalar::Word]),
            // A slice or text carries its length beside the address, and
            // a trait object its vtable's index.
            _ if is_fat_ref(ty) || is_gc_ref(ty) => out.extend(FAT_REF),
            // A routine value the same: the address of what it captured,
            // and the vtable of its code.
            CTy::Routine { .. } => out.extend(FAT_REF),
            _ if self.is_int(ty) => out.extend([Scalar::Int]),
            _ if let Some(words) = self.owned_words(ty) => out.extend(words.iter().copied()),
            _ => match self.expand(ty) {
                Some(CTy::Shape(cyallo_hir::hir::ShapeKind::Record, fields)) => {
                    for (_, field) in fields.iter() {
                        self.lay(field, out, depth + 1)?;
                    }
                }
                Some(CTy::Enum(variants)) => {
                    let mut widest = Vec::new();
                    for (_, payload) in variants.iter() {
                        if let Some(p) = payload {
                            let mut inner = Vec::new();
                            self.lay(p, &mut inner, depth + 1)?;
                            if inner.len() > widest.len() {
                                widest = inner;
                            }
                        }
                    }
                    let tag = self.tag_at(ty, depth)?;
                    if tag.full().is_some() {
                        // The payload's registers, but the one that may
                        // hold a value the payload can't be.
                        let raw = tag.register.and_then(|r| widest.get_mut(r as usize));
                        *raw.ok_or_else(|| self.unlaid(ty))? = tag.scalar;
                        out.extend(widest);
                    } else {
                        out.extend([TAG]);
                        out.extend(std::iter::repeat_n(Scalar::Word, widest.len()));
                    }
                }
                _ => return Err(self.unlaid(ty)),
            },
        }
        Ok(())
    }

    /// Where, from the start of a record of type `ty`, its field `name`
    /// starts, and the field's type.
    pub fn field(&self, ty: &CTy, name: Symbol) -> Result<(usize, CTy), Unlaid> {
        let Some(CTy::Shape(_, fields)) = self.expand(ty) else {
            return Err(self.unlaid(ty));
        };
        let mut offset = 0;
        for (n, field) in fields.iter() {
            if *n == name {
                return Ok((offset, field.clone()));
            }
            offset += self.layout(field)?.len();
        }
        Err(self.unlaid(ty))
    }

    /// The type of the field `name` of `ty`, whether or not the value can
    /// be in registers, which one with an array in it can't.
    pub(super) fn field_ty(&self, ty: &CTy, name: Symbol) -> Option<CTy> {
        let Some(CTy::Shape(_, fields)) = self.expand(ty) else {
            return None;
        };
        fields
            .iter()
            .find(|(n, _)| *n == name)
            .map(|(_, field)| field.clone())
    }

    /// Where, from the start of a tuple of type `ty`, its element `index`
    /// starts, and the element's type.
    pub fn element(&self, ty: &CTy, index: u32) -> Result<(usize, CTy), Unlaid> {
        let CTy::Tuple(items) = ty else {
            return Err(self.unlaid(ty));
        };
        let mut offset = 0;
        for (i, item) in items.iter().enumerate() {
            if i == index as usize {
                return Ok((offset, item.clone()));
            }
            offset += self.layout(item)?.len();
        }
        Err(self.unlaid(ty))
    }

    /// Where, from the start of an enum of type `ty`, the payload of
    /// variant `index` starts, and its type: just after the tag, or first
    /// if the tag isn't one of its own.
    pub fn payload(&self, ty: &CTy, index: u32) -> Result<(usize, CTy), Unlaid> {
        let Some(CTy::Enum(variants)) = self.expand(ty) else {
            return Err(self.unlaid(ty));
        };
        let at = usize::from(self.tag(ty)?.full().is_none());
        match variants.get(index as usize) {
            Some((_, Some(payload))) => Ok((at, payload.clone())),
            Some((_, None)) => Ok((at, CTy::unit())),
            None => Err(self.unlaid(ty)),
        }
    }

    /// How a value of type `ty` lies in memory.
    pub fn mem(&self, ty: &CTy) -> Result<Mem, Unlaid> {
        self.mem_at(ty, 0)
    }

    pub(super) fn mem_at(&self, ty: &CTy, depth: u32) -> Result<Mem, Unlaid> {
        if depth > MAX_DEPTH {
            return Err(self.unlaid(ty));
        }
        // Once per distinct type, for one with parts.
        let has_parts = !matches!(ty, CTy::Prim(_) | CTy::Ranged(_) | CTy::Ref { .. });
        if has_parts && let Some(&known) = self.layouts.in_memory.borrow().get(ty) {
            return Ok(known);
        }
        let mem = self.find_mem(ty, depth)?;
        if mem.size > MAX_VALUE_BYTES {
            return Err(self.unlaid(ty));
        }
        if has_parts {
            self.layouts.in_memory.borrow_mut().insert(ty.clone(), mem);
        }
        Ok(mem)
    }

    fn find_mem(&self, ty: &CTy, depth: u32) -> Result<Mem, Unlaid> {
        let unlaid = || self.unlaid(ty);
        Ok(match ty {
            CTy::Prim(Prim::Never) => Mem::EMPTY,
            CTy::Prim(Prim::Type | Prim::Constraint) if self.checking => Mem::scalar(Scalar::Word),
            CTy::Prim(p) => Mem::scalar(Scalar::of(*p).ok_or_else(unlaid)?),
            CTy::Ranged(range) => Mem::scalar(Scalar::of(range.base()).ok_or_else(unlaid)?),
            CTy::Ref { sized: true, .. } => Mem::scalar(Scalar::Word),
            _ if is_word_pointer(ty) => Mem::scalar(Scalar::Word),
            _ if self.is_int(ty) => Mem::scalar(Scalar::Int),
            // A routine value is two words too: its block and its vtable.
            _ if is_fat_ref(ty) || is_gc_ref(ty) || matches!(ty, CTy::Routine { .. }) => {
                sequence(FAT_REF.map(Mem::scalar), &mut Vec::new()).ok_or_else(unlaid)?
            }
            _ if let Some(words) = self.owned_words(ty) => {
                sequence(words.iter().map(|&w| Mem::scalar(w)), &mut Vec::new())
                    .ok_or_else(unlaid)?
            }
            CTy::Tuple(items) => {
                let mut fields = Vec::with_capacity(items.len());
                for item in items.iter() {
                    fields.push(self.mem_at(item, depth + 1)?);
                }
                sequence(fields, &mut Vec::new()).ok_or_else(unlaid)?
            }
            CTy::Array {
                elem,
                len: Some(len),
            } => {
                let elem = self.mem_at(elem, depth + 1)?;
                Mem {
                    size: elem.size.checked_mul(*len).ok_or_else(unlaid)?,
                    align: elem.align,
                }
            }
            _ => match self.expand(ty) {
                Some(CTy::Shape(cyallo_hir::hir::ShapeKind::Record, fields)) => {
                    let mut mems = Vec::with_capacity(fields.len());
                    for (_, field) in fields.iter() {
                        mems.push(self.mem_at(field, depth + 1)?);
                    }
                    sequence(mems, &mut Vec::new()).ok_or_else(unlaid)?
                }
                Some(CTy::Enum(variants)) => {
                    let mut payload = Mem::EMPTY;
                    for (_, p) in variants.iter() {
                        if let Some(p) = p {
                            let m = self.mem_at(p, depth + 1)?;
                            payload.size = payload.size.max(m.size);
                            payload.align = payload.align.max(m.align);
                        }
                    }
                    let tag = match self.tag_at(ty, depth)?.full() {
                        Some(_) => Mem::EMPTY,
                        None => Mem::scalar(TAG),
                    };
                    sequence([tag, payload], &mut Vec::new()).ok_or_else(unlaid)?
                }
                _ => return Err(unlaid()),
            },
        })
    }

    /// Where, from the start of a record of type `ty` in memory, its field
    /// `name` starts, and the field's type.
    pub fn mem_field(&self, ty: &CTy, name: Symbol) -> Result<(u64, CTy), Unlaid> {
        let Some(CTy::Shape(_, fields)) = self.expand(ty) else {
            return Err(self.unlaid(ty));
        };
        let index = fields
            .iter()
            .position(|(n, _)| *n == name)
            .ok_or_else(|| self.unlaid(ty))?;
        let at = self.offsets(ty, fields.iter().map(|(_, t)| t), index)?;
        Ok((at, fields[index].1.clone()))
    }

    /// Where, from the start of a tuple of type `ty` in memory, its
    /// element `index` starts, and the element's type.
    pub fn mem_element(&self, ty: &CTy, index: u32) -> Result<(u64, CTy), Unlaid> {
        let CTy::Tuple(items) = ty else {
            return Err(self.unlaid(ty));
        };
        let item = items.get(index as usize).ok_or_else(|| self.unlaid(ty))?;
        let at = self.offsets(ty, items.iter(), index as usize)?;
        Ok((at, item.clone()))
    }

    /// Where, from the start of an enum of type `ty` in memory, the payload
    /// of variant `index` starts, and its type: after the tag, aligned for
    /// every payload, or first if the tag isn't one of its own.
    pub fn mem_payload(&self, ty: &CTy, index: u32) -> Result<(u64, CTy), Unlaid> {
        let (_, payload) = self.payload(ty, index)?;
        if self.tag(ty)?.full().is_some() {
            return Ok((0, payload));
        }
        let Some(CTy::Enum(variants)) = self.expand(ty) else {
            return Err(self.unlaid(ty));
        };
        let mut align = 1;
        for (_, p) in variants.iter() {
            if let Some(p) = p {
                align = self.mem(p)?.align.max(align);
            }
        }
        Ok((TAG.bytes().next_multiple_of(align), payload))
    }

    /// The element, length and stride of an array type.
    pub fn array(&self, ty: &CTy) -> Result<ArrayLayout, Unlaid> {
        let CTy::Array {
            elem,
            len: Some(len),
        } = ty
        else {
            return Err(self.unlaid(ty));
        };
        Ok(ArrayLayout {
            elem: (**elem).clone(),
            len: *len,
            stride: self.mem(elem)?.size,
        })
    }

    /// Where field `index` of `fields`, laid out one after another, starts.
    fn offsets<'t>(
        &self,
        ty: &CTy,
        fields: impl Iterator<Item = &'t CTy>,
        index: usize,
    ) -> Result<u64, Unlaid> {
        let mut mems = Vec::new();
        for field in fields.take(index + 1) {
            mems.push(self.mem(field)?);
        }
        let mut offsets = Vec::with_capacity(mems.len());
        sequence(mems, &mut offsets).ok_or_else(|| self.unlaid(ty))?;
        offsets.get(index).copied().ok_or_else(|| self.unlaid(ty))
    }
}

/// True if `ty` is a pointer laid out as one word: an `rc` value's or a
/// `gc` object's address, or for `indirect gc` the index of its root
/// (Q60). A `string`'s units come after their count, so one to it is a
/// word too (Q60.11). One to another unsized value isn't lowered yet.
pub(super) fn is_word_pointer(ty: &CTy) -> bool {
    let CTy::Pointer { kind, inner } = ty else {
        return false;
    };
    let unsized_target = is_run(inner)
        || matches!(
            **inner,
            CTy::Dyn(_) | CTy::Shape(ShapeKind::Object | ShapeKind::Dynamic, _)
        );
    // A `string` lives only under `gc`.
    let counted = matches!(kind, PointerKind::Rc | PointerKind::WeakRc);
    let string = matches!(**inner, CTy::Prim(Prim::String));
    word_pointer(*kind) && !unsized_target && !(counted && string)
}

fn word_pointer(kind: PointerKind) -> bool {
    match kind {
        PointerKind::Rc
        | PointerKind::Gc
        | PointerKind::FrozenGc
        | PointerKind::WeakGc
        | PointerKind::PinnedGc
        | PointerKind::IndirectGc => true,
        // Two words.
        PointerKind::GcRef | PointerKind::FrozenGcRef => false,
        // Not lowered yet: reported where it is laid out.
        PointerKind::WeakRc => false,
    }
}
