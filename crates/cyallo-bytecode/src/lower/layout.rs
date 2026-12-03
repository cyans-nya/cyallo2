//! How a value is laid out in scalar registers (Q39.7): a primitive takes
//! one, a tuple or record one per scalar it holds, in order, a reference
//! one (an address in the frame area), and `()` none.
//!
//! An enum takes a tag, its variant's position, then as many registers as
//! its largest payload needs; each variant lays its payload out from the
//! first of them, as WebAssembly's multi-value results would (*Assumed*, a
//! reading of Q39.7). What doesn't lay out yet (arrays, slices, pointers,
//! routine values, fat references) is reported as not lowered.

use std::fmt;

use cyallo_air::prim::{Prim, PrimClass};
use cyallo_lexer::Symbol;

use super::cty::{CTy, Types};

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

    /// The width in bits.
    pub fn bits(self) -> u32 {
        match self {
            Self::Bool => 1,
            Self::I8 | Self::U8 => 8,
            Self::I16 | Self::U16 => 16,
            Self::I32 | Self::U32 | Self::Char | Self::F32 => 32,
            Self::I64 | Self::U64 | Self::F64 | Self::Word => 64,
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
const MAX_DEPTH: u32 = 64;

/// The register an enum's tag takes.
pub const TAG: Scalar = Scalar::U64;

impl Types<'_> {
    fn unlaid(&self, ty: &CTy) -> Unlaid {
        Unlaid { ty: self.show(ty) }
    }

    /// The registers a value of type `ty` takes.
    pub fn layout(&self, ty: &CTy) -> Result<Vec<Scalar>, Unlaid> {
        let mut out = Vec::new();
        self.lay(ty, &mut out, 0)?;
        Ok(out)
    }

    fn lay(&self, ty: &CTy, out: &mut Vec<Scalar>, depth: u32) -> Result<(), Unlaid> {
        if depth > MAX_DEPTH {
            return Err(self.unlaid(ty));
        }
        match ty {
            CTy::Prim(Prim::Never) => {}
            CTy::Prim(p) => out.push(Scalar::of(*p).ok_or_else(|| self.unlaid(ty))?),
            CTy::Tuple(items) => {
                for item in items {
                    self.lay(item, out, depth + 1)?;
                }
            }
            // A reference to something unsized carries a length: not yet.
            CTy::Ref { sized: true, .. } => out.push(Scalar::Word),
            _ => match self.expand(ty) {
                Some(CTy::Shape(cyallo_hir::hir::ShapeKind::Record, fields)) => {
                    for (_, field) in &fields {
                        self.lay(field, out, depth + 1)?;
                    }
                }
                Some(CTy::Enum(variants)) => {
                    let mut widest = 0;
                    for (_, payload) in &variants {
                        if let Some(p) = payload {
                            let mut inner = Vec::new();
                            self.lay(p, &mut inner, depth + 1)?;
                            widest = widest.max(inner.len());
                        }
                    }
                    out.push(TAG);
                    out.extend(std::iter::repeat_n(Scalar::Word, widest));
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
        for (n, field) in &fields {
            if *n == name {
                return Ok((offset, field.clone()));
            }
            offset += self.layout(field)?.len();
        }
        Err(self.unlaid(ty))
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
    /// variant `index` starts, and its type: just after the tag.
    pub fn payload(&self, ty: &CTy, index: u32) -> Result<(usize, CTy), Unlaid> {
        let Some(CTy::Enum(variants)) = self.expand(ty) else {
            return Err(self.unlaid(ty));
        };
        match variants.get(index as usize) {
            Some((_, Some(payload))) => Ok((1, payload.clone())),
            Some((_, None)) => Ok((1, CTy::Tuple(Vec::new()))),
            None => Err(self.unlaid(ty)),
        }
    }
}
