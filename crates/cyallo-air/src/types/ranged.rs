//! Ranged integers, `u8 in 0..=100` (Q61): what a written range makes, once
//! its base and its ends are known.

use super::comptime::{ArgValue, Value};
use super::{Builder, TyId, TyKind, TypeTable, Written};
use crate::error::AirError;
use crate::int_range::{IntRange, Ints, RangeError, Ranged};
use crate::prim::Prim;
use crate::res::DefId;

/// What an end of a range is.
enum End {
    /// Not written.
    Open,
    Known(dashu_int::IBig),
    /// Not known here, or reported.
    Unknown,
}

/// Whether `as` converts from one number type to another, one of them
/// ranged.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Converts {
    /// Every value of the one is a value of the other.
    Fits,
    /// Not every value is, so only a check at runtime tells.
    Narrows,
    /// They aren't both numbers.
    Never,
}

/// A primitive, or a ranged integer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Scalar {
    Prim(Prim),
    Ranged(IntRange),
}

impl Scalar {
    /// The integers it holds, if it is an integer type.
    fn ints(self) -> Option<Ints> {
        match self {
            Self::Prim(prim) => prim.is_int().then_some(Ints::Whole(prim)),
            Self::Ranged(range) => Some(Ints::Part(range)),
        }
    }

    /// Whether every value of `self` is one of `to`, one of them ranged
    /// (Q61.4). `char` and `bool` convert as they do with the base.
    pub fn converts(self, to: Self) -> Converts {
        let fits = |fits| {
            if fits {
                Converts::Fits
            } else {
                Converts::Narrows
            }
        };
        match (self, to) {
            (Self::Prim(_), Self::Prim(_)) => Converts::Never,
            (Self::Ranged(from), Self::Prim(prim)) => match to.ints() {
                Some(to) => fits(Ints::Part(from).fits(to)),
                None if prim.is_number() => fits(from.base().widens_to(prim)),
                None if from.base().widens_to(prim) => Converts::Fits,
                None => Converts::Never,
            },
            (_, Self::Ranged(to)) => match (self.ints(), self) {
                (Some(from), _) => fits(from.fits(Ints::Part(to))),
                (None, Self::Prim(prim)) if prim.is_number() => Converts::Narrows,
                (None, _) => Converts::Never,
            },
        }
    }
}

impl TypeTable {
    /// Whether every value of the number type `from` is one of `to`, as
    /// [`Scalar::converts`].
    pub fn converts(&self, from: TyId, to: TyId) -> Converts {
        match (self.scalar(from), self.scalar(to)) {
            (Some(from), Some(to)) => from.converts(to),
            _ => Converts::Never,
        }
    }

    fn scalar(&self, ty: TyId) -> Option<Scalar> {
        match *self.kind(self.named(ty)) {
            TyKind::Prim(prim) => Some(Scalar::Prim(prim)),
            TyKind::Ranged(range) => Some(Scalar::Ranged(range)),
            _ => None,
        }
    }

    /// The integers `ty` holds, if it is an integer type.
    pub fn ints(&self, ty: TyId) -> Option<Ints> {
        self.scalar(ty)?.ints()
    }
}

impl Builder<'_> {
    /// The type `base in start..=end` names. `None` where that isn't known:
    /// in a type-building `fn`'s own body, whose calls each have their
    /// type, or after an error, which is reported.
    pub(super) fn in_range(
        &mut self,
        base: TyId,
        start: Option<Written>,
        end: Option<Written>,
    ) -> Option<TyId> {
        let written = start.or(end)?;
        let base = self.reduced(base);
        let prim = match *self.table.kind(base) {
            TyKind::Prim(prim) if prim.is_int() => prim,
            TyKind::Error | TyKind::Unknown | TyKind::Var(_) => return None,
            TyKind::ConstParam { def, .. } if self.builds_type(def) => return None,
            _ => {
                let (file, span) = self.written_at(written)?;
                self.report_once(AirError::RangeBase {
                    file,
                    span,
                    ty: base,
                });
                return None;
            }
        };
        let (low, high) = match (self.range_end(start, base), self.range_end(end, base)) {
            (End::Unknown, _) | (_, End::Unknown) => return None,
            (low, high) => (low.known(), high.known()),
        };
        let error = match IntRange::between(prim, low, high) {
            Ok(Ranged::Whole) => return Some(base),
            Ok(Ranged::Part(range)) => return Some(self.table.intern(TyKind::Ranged(range))),
            Err(error) => error,
        };
        let (file, span) = self.written_at(written)?;
        self.report_once(match error {
            RangeError::Outside(value) => AirError::RangeEndOutside {
                file,
                span,
                value,
                ty: prim,
            },
            RangeError::Empty => AirError::EmptyRange { file, span },
        });
        None
    }

    /// The type a range's end is checked as: its base, or not known where
    /// the base is a type-building `fn`'s parameter, whose calls each check
    /// that the value fits.
    pub(super) fn end_ty(&mut self, base: TyId) -> TyId {
        let base = self.reduced(base);
        match self.table.kind(base) {
            TyKind::Prim(prim) if prim.is_int() => base,
            _ => self.table.intern(TyKind::Unknown),
        }
    }

    fn range_end(&mut self, end: Option<Written>, base: TyId) -> End {
        let Some(end) = end else {
            return End::Open;
        };
        let expected = self.end_ty(base);
        match self.arg_value(end, expected) {
            ArgValue::Known(value) => match value.value() {
                Value::Int { value, .. } => End::Known(value.clone()),
                // Checked as an integer, so nothing else is reported here
                // but where the base isn't known.
                _ => {
                    if let Some((file, span)) = self.written_at(end) {
                        self.report_once(AirError::RangeEndNotInteger { file, span });
                    }
                    End::Unknown
                }
            },
            ArgValue::Param(def, _) => {
                self.range_of_param(end, def);
                End::Unknown
            }
            ArgValue::Unknown => End::Unknown,
        }
    }

    /// Reports an end that is a parameter of a routine that builds no type:
    /// it is known only for each call (Q44.10).
    fn range_of_param(&mut self, end: Written, def: DefId) {
        if let Some(at) = self.written_at(end) {
            self.param_dependent_at(at, def);
        }
    }

    /// `ty`, or the type it is another name for.
    fn reduced(&mut self, ty: TyId) -> TyId {
        let mut ty = ty;
        for _ in 0..super::MAX_NESTING {
            ty = match *self.table.kind(ty) {
                TyKind::Const(def) => {
                    if !self.table.computed.contains_key(&def) {
                        self.computed_or_value(def);
                    }
                    match self.table.computed.get(&def) {
                        Some(&to) => to,
                        None => return ty,
                    }
                }
                TyKind::InRange { base, start, end } => match self.in_range(base, start, end) {
                    Some(to) => to,
                    None => return self.table.intern(TyKind::Unknown),
                },
                TyKind::Apply { def, ref args } => {
                    if !self.table.expansions.contains_key(&ty) {
                        let args = args.clone();
                        let expansion = self.expand(def, &args);
                        self.table.record_expansion(ty, expansion);
                    }
                    match self.table.expansion(ty) {
                        Some(&super::Expansion::Alias(to)) => to,
                        _ => return ty,
                    }
                }
                _ => return ty,
            };
        }
        ty
    }
}

impl End {
    fn known(self) -> Option<dashu_int::IBig> {
        match self {
            Self::Known(value) => Some(value),
            Self::Open | Self::Unknown => None,
        }
    }
}

/// True if the integer `value` is one of `ints`.
pub(super) fn holds(ints: Ints, value: &dashu_int::IBig) -> bool {
    match ints {
        Ints::Whole(prim) => super::check::value_fits(value, prim),
        Ints::Part(range) => range.contains(value),
    }
}

/// The primitive `ints` are values of.
pub(super) fn base(ints: Ints) -> Prim {
    match ints {
        Ints::Whole(prim) => prim,
        Ints::Part(range) => range.base(),
    }
}
