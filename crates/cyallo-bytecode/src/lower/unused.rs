//! The values a type can't be, which an enum around it can use to say it
//! is another variant (Q61.7): a `u8 in 0..=100` is never 101, a `bool`
//! never 2, and an address never 0.

use cyallo_air::prim::Prim;
use cyallo_hir::hir::{PointerKind, ShapeKind};

use super::cty::{CTy, Types};
use super::layout::{MAX_DEPTH, Mem, Scalar, Unlaid};
use super::ops::range_ends;

/// The last `char`.
const LAST_CHAR: i128 = char::MAX as i128;

/// The values one register or place in memory is used for: those from
/// `low` to `high`, of all that `scalar` holds. The rest are unused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Used {
    /// How the values are held: an integer, for a `bool` or `char` one as
    /// wide, since an unused value is neither.
    pub scalar: Scalar,
    low: i128,
    high: i128,
}

impl Used {
    /// The first and last value `scalar`, an integer, holds.
    fn limits(scalar: Scalar) -> (i128, i128) {
        let bits = scalar.bits();
        if scalar.signed() {
            let half = 1i128 << (bits - 1);
            (-half, half - 1)
        } else {
            (0, (1i128 << bits) - 1)
        }
    }

    /// How many values past `high`, and before `low`, are unused.
    fn spare(self) -> (i128, i128) {
        let (first, last) = Self::limits(self.scalar);
        (last - self.high, self.low - first)
    }

    /// How many values are unused.
    fn count(self) -> i128 {
        let (above, below) = self.spare();
        above + below
    }

    /// The unused value `n`, as a register holds it: from just past the
    /// last used one, then from just before the first.
    pub(super) fn unused(self, n: u32) -> u64 {
        let n = i128::from(n);
        let (above, _) = self.spare();
        let value = if n < above {
            self.high + 1 + n
        } else {
            self.low - 1 - (n - above)
        };
        self.scalar.normalize(value as u64)
    }

    /// These with the first `count` unused values used too, if there are
    /// so many.
    fn with(self, count: u32) -> Option<Self> {
        let count = i128::from(count);
        if count > self.count() {
            return None;
        }
        let (above, _) = self.spare();
        let past = count.min(above);
        Some(Self {
            high: self.high + past,
            low: self.low - (count - past),
            ..self
        })
    }

    /// The first value as a register holds it, and how many follow it.
    pub(super) fn span(self) -> (u64, u64) {
        (
            self.scalar.normalize(self.low as u64),
            (self.high - self.low) as u64,
        )
    }
}

/// Where a value holds a register that is never some of its values.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Unused {
    /// The register, from the value's first; `None` for a value that holds
    /// an array, which is only ever in memory.
    pub register: Option<u32>,
    /// Its byte, from the value's start in memory.
    pub offset: u64,
    /// What it is used for.
    pub used: Used,
}

impl Unused {
    /// A value that starts with an address, which is never 0: every
    /// block, frame and object is somewhere, and so is what an empty `Vec`
    /// points to ([`super::owned::NO_BLOCK`]).
    const ADDRESS: Self = Self::scalar(Used {
        scalar: Scalar::Word,
        low: 1,
        high: u64::MAX as i128,
    });

    /// A value that is one scalar.
    const fn scalar(used: Used) -> Self {
        Self {
            register: Some(0),
            offset: 0,
            used,
        }
    }

    /// This, in a value that starts `register` and `offset` into another.
    fn within(self, register: Option<u32>, offset: u64) -> Self {
        Self {
            register: self.register.zip(register).map(|(r, first)| r + first),
            offset: self.offset + offset,
            ..self
        }
    }

    /// This with `count` more values used, if it has so many.
    pub(super) fn with(self, count: u32) -> Option<Self> {
        Some(Self {
            used: self.used.with(count)?,
            ..self
        })
    }
}

impl Types<'_> {
    /// The part of a value of type `ty` with the most unused values, if
    /// one has any; the first of several with as many.
    pub(super) fn unused_at(&self, ty: &CTy, depth: u32) -> Result<Option<Unused>, Unlaid> {
        if depth > MAX_DEPTH {
            return Err(self.unlaid(ty));
        }
        Ok(match ty {
            CTy::Prim(Prim::Bool) => Some(Unused::scalar(Used {
                scalar: Scalar::U8,
                low: 0,
                high: 1,
            })),
            CTy::Prim(Prim::Char) => Some(Unused::scalar(Used {
                scalar: Scalar::U32,
                low: 0,
                high: LAST_CHAR,
            })),
            CTy::Ranged(range) => {
                let scalar = Scalar::of(range.base()).ok_or_else(|| self.unlaid(ty))?;
                let (low, high) = range_ends(**range, scalar);
                let value = |bits: u64| {
                    if scalar.signed() {
                        i128::from(bits.cast_signed())
                    } else {
                        i128::from(bits)
                    }
                };
                Some(Unused::scalar(Used {
                    scalar,
                    low: value(low),
                    high: value(high),
                }))
            }
            CTy::Tuple(items) => self.unused_in(ty, items.iter(), depth)?,
            CTy::Ref { .. } => Some(Unused::ADDRESS),
            CTy::Pointer { kind, .. } => match kind {
                PointerKind::Rc
                | PointerKind::Gc
                | PointerKind::FrozenGc
                | PointerKind::PinnedGc
                | PointerKind::GcRef
                | PointerKind::FrozenGcRef => Some(Unused::ADDRESS),
                // The collector clears a weak one to 0 (Q60.5), and an
                // `indirect gc` is the index of a root, from 0.
                PointerKind::WeakGc | PointerKind::WeakRc | PointerKind::IndirectGc => None,
            },
            // Any bits, and for a routine value that captured nothing, no
            // address.
            CTy::Prim(_) | CTy::Routine { .. } | CTy::Dyn(_) | CTy::Slice(_) | CTy::Unknown => None,
            // An array has no registers, so its elements are left alone.
            CTy::Array { .. } => None,
            _ if self.is_int(ty) => None,
            // Both start with their block's address.
            _ if self.owned(ty).is_some() => Some(Unused::ADDRESS),
            CTy::Named(_) | CTy::Apply(..) | CTy::Shape(..) | CTy::Enum(_) => {
                // Once per distinct type, which may be a part many times
                // over.
                if let Some(&known) = self.layouts.unused.borrow().get(ty) {
                    return Ok(known);
                }
                let found = match self.expand(ty) {
                    Some(CTy::Shape(ShapeKind::Record, fields)) => {
                        self.unused_in(ty, fields.iter().map(|(_, field)| field), depth)?
                    }
                    Some(CTy::Enum(_)) => self.tag_at(ty, depth)?.left(),
                    _ => None,
                };
                self.layouts.unused.borrow_mut().insert(ty.clone(), found);
                found
            }
        })
    }

    /// [`Self::unused_at`] for `fields` laid out one after another in a
    /// `ty`.
    fn unused_in<'t>(
        &self,
        ty: &CTy,
        fields: impl Iterator<Item = &'t CTy>,
        depth: u32,
    ) -> Result<Option<Unused>, Unlaid> {
        let mut best: Option<Unused> = None;
        let mut register = Some(0);
        let mut before = Mem::EMPTY;
        for field in fields {
            let mem = self.mem_at(field, depth + 1)?;
            // Where a field after those before it starts.
            let offset = before.size.checked_next_multiple_of(mem.align);
            let offset = offset.ok_or_else(|| self.unlaid(ty))?;
            if let Some(found) = self.unused_at(field, depth + 1)?
                && best.is_none_or(|b| found.used.count() > b.used.count())
            {
                best = Some(found.within(register, offset));
            }
            // An array, or a value too big for registers, has a layout in
            // memory only.
            register = register
                .zip(self.layout(field).ok())
                .and_then(|(r, scalars)| r.checked_add(u32::try_from(scalars.len()).ok()?));
            before.size = offset
                .checked_add(mem.size)
                .ok_or_else(|| self.unlaid(ty))?;
        }
        Ok(best.filter(|b| b.used.count() > 0))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn used(scalar: Scalar, low: i128, high: i128) -> Used {
        Used { scalar, low, high }
    }

    #[test]
    fn unused_values_go_past_the_end_then_before_the_start() {
        let digit = used(Scalar::U8, 2, 253);
        assert_eq!([0, 1, 2, 3].map(|n| digit.unused(n)), [254, 255, 1, 0]);
        assert_eq!(digit.count(), 4);
        let small = used(Scalar::I8, -126, 127);
        assert_eq!([0, 1].map(|n| small.unused(n).cast_signed()), [-127, -128]);
        assert_eq!(used(Scalar::U64, 1, u64::MAX.into()).unused(0), 0);
    }

    #[test]
    fn those_taken_are_used_by_what_is_around() {
        let digit = used(Scalar::U8, 2, 253);
        assert_eq!(digit.with(3), Some(used(Scalar::U8, 1, 255)));
        assert_eq!(digit.with(4), Some(used(Scalar::U8, 0, 255)));
        assert_eq!(digit.with(5), None);
        assert_eq!(used(Scalar::U8, 0, 255).with(1), None);
    }
}
