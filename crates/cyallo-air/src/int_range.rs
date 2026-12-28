//! The values a ranged integer type may hold (Q61): `u8 in 0..=100`.

use std::fmt;

use dashu_int::IBig;

use crate::prim::Prim;

/// The integers of a base type from one end to the other, both included:
/// never every value of the base, and never none.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct IntRange {
    base: Prim,
    /// The first value, as [`bits`] writes it; `None` for the base's own.
    low: Option<u128>,
    /// The last value; `None` for the base's own.
    high: Option<u128>,
}

/// What a base and two written ends make.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ranged {
    /// Every value of the base, which is the base itself.
    Whole,
    /// Some of them.
    Part(IntRange),
}

/// Why two ends make no type.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RangeError {
    /// An end isn't a value of the base on every target.
    Outside(IBig),
    /// The first value is past the last.
    Empty,
}

/// The first and last value of an integer type `bits` wide.
fn limits(signed: bool, bits: u32) -> (IBig, IBig) {
    let bits = bits as usize;
    if signed {
        let half = IBig::ONE << (bits - 1);
        (-half.clone(), half - IBig::ONE)
    } else {
        (IBig::ZERO, (IBig::ONE << bits) - IBig::ONE)
    }
}

/// `value`, which fits `base`, in 128 bits: two's complement if `base` is
/// signed.
fn bits(base: Prim, value: &IBig) -> Option<u128> {
    if base.is_signed() {
        i128::try_from(value).ok().map(i128::cast_unsigned)
    } else {
        u128::try_from(value).ok()
    }
}

impl IntRange {
    /// The values of the integer type `base` from `low` to `high`, each
    /// the base's own end if not written.
    pub fn between(
        base: Prim,
        low: Option<IBig>,
        high: Option<IBig>,
    ) -> Result<Ranged, RangeError> {
        // What every target's `base` holds.
        let (least, _) = base.bits_anywhere();
        let (first, last) = limits(base.is_signed(), least);
        for end in [&low, &high].into_iter().flatten() {
            if *end < first || last < *end {
                return Err(RangeError::Outside(end.clone()));
            }
        }
        if let (Some(low), Some(high)) = (&low, &high)
            && high < low
        {
            return Err(RangeError::Empty);
        }
        // An end that is the base's own on every target is left out, so
        // one set of values is one type.
        let (own_first, own_last) = limits(base.is_signed(), base.bits());
        let low = low.filter(|low| *low != own_first);
        let high = high.filter(|high| *high != own_last);
        let range = Self {
            base,
            low: low.and_then(|low| bits(base, &low)),
            high: high.and_then(|high| bits(base, &high)),
        };
        Ok(if range.low.is_none() && range.high.is_none() {
            Ranged::Whole
        } else {
            Ranged::Part(range)
        })
    }

    /// The integer type whose values these are.
    pub fn base(self) -> Prim {
        self.base
    }

    /// The first value in 128 bits, two's complement for a signed base;
    /// `None` for the base's own.
    pub fn low_bits(self) -> Option<u128> {
        self.low
    }

    /// The last value, as [`Self::low_bits`].
    pub fn high_bits(self) -> Option<u128> {
        self.high
    }

    fn value(self, bits: u128) -> IBig {
        if self.base.is_signed() {
            IBig::from(bits.cast_signed())
        } else {
            IBig::from(bits)
        }
    }

    /// The first and last value, where the base is `width` bits wide.
    fn ends(self, width: u32) -> (IBig, IBig) {
        let (first, last) = limits(self.base.is_signed(), width);
        (
            self.low.map_or(first, |low| self.value(low)),
            self.high.map_or(last, |high| self.value(high)),
        )
    }

    /// True if `value` is one of these on every target.
    pub fn contains(self, value: &IBig) -> bool {
        let (first, last) = self.ends(self.base.bits());
        first <= *value && *value <= last
    }
}

/// An integer type, whole or ranged.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ints {
    /// Every value of a primitive.
    Whole(Prim),
    /// A ranged integer's.
    Part(IntRange),
}

impl Ints {
    fn base(self) -> Prim {
        match self {
            Self::Whole(prim) => prim,
            Self::Part(range) => range.base,
        }
    }

    fn ends(self, width: u32) -> (IBig, IBig) {
        match self {
            Self::Whole(prim) => limits(prim.is_signed(), width),
            Self::Part(range) => range.ends(width),
        }
    }

    /// True if every value of `self` is a value of `to` on every target:
    /// what `as` converts (Q47, Q61.4).
    pub fn fits(self, to: Self) -> bool {
        let (from, into) = if self.base() == to.base() {
            // One type, as wide on both sides whatever the target.
            (self.base().bits(), self.base().bits())
        } else {
            (self.base().bits_anywhere().1, to.base().bits_anywhere().0)
        };
        let (first, last) = self.ends(from);
        let (to_first, to_last) = to.ends(into);
        to_first <= first && last <= to_last
    }
}

impl fmt::Display for IntRange {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} in ", self.base)?;
        match self.low {
            Some(low) => write!(f, "{}", self.value(low))?,
            // `..=9` for a signed base; an unsigned one starts at 0.
            None if self.base.is_signed() => {}
            None => f.write_str("0")?,
        }
        match self.high {
            Some(high) => write!(f, "..={}", self.value(high)),
            None => f.write_str(".."),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn part(base: Prim, low: Option<i64>, high: Option<i64>) -> IntRange {
        match IntRange::between(base, low.map(IBig::from), high.map(IBig::from)) {
            Ok(Ranged::Part(range)) => range,
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn one_set_of_values_is_one_type() {
        assert_eq!(
            part(Prim::U8, Some(0), Some(9)),
            part(Prim::U8, None, Some(9))
        );
        assert_eq!(
            IntRange::between(Prim::U8, Some(IBig::ZERO), Some(IBig::from(255))),
            Ok(Ranged::Whole)
        );
        assert_ne!(
            part(Prim::U8, None, Some(9)),
            part(Prim::U16, None, Some(9))
        );
    }

    #[test]
    fn ends_are_values_of_the_base_on_every_target() {
        let outside = |base, high: u64| {
            IntRange::between(base, None, Some(IBig::from(high)))
                == Err(RangeError::Outside(IBig::from(high)))
        };
        assert!(outside(Prim::U8, 256));
        assert!(outside(Prim::Usize, 1 << 32));
        assert!(!outside(Prim::U64, 1 << 32));
        assert_eq!(
            IntRange::between(Prim::U8, Some(IBig::from(5)), Some(IBig::from(4))),
            Err(RangeError::Empty)
        );
    }

    #[test]
    fn fits_where_every_value_does() {
        let digit = Ints::Part(part(Prim::U8, None, Some(9)));
        let percent = Ints::Part(part(Prim::U32, None, Some(100)));
        let word = Ints::Part(part(Prim::Usize, Some(1), None));
        assert!(digit.fits(Ints::Whole(Prim::U8)));
        assert!(digit.fits(Ints::Whole(Prim::I8)));
        assert!(digit.fits(percent));
        assert!(!percent.fits(digit));
        assert!(percent.fits(Ints::Whole(Prim::U8)));
        assert!(!Ints::Whole(Prim::U8).fits(digit));
        assert!(word.fits(Ints::Whole(Prim::Usize)));
        assert!(!word.fits(Ints::Whole(Prim::U32)));
        assert!(word.fits(Ints::Whole(Prim::U64)));
        assert!(!Ints::Part(part(Prim::I8, Some(-1), None)).fits(Ints::Whole(Prim::U8)));
    }

    #[test]
    fn shows_as_written() {
        assert_eq!(part(Prim::U8, None, Some(9)).to_string(), "u8 in 0..=9");
        assert_eq!(part(Prim::U64, Some(1), None).to_string(), "u64 in 1..");
        assert_eq!(part(Prim::I8, None, Some(0)).to_string(), "i8 in ..=0");
        assert_eq!(
            part(Prim::I8, Some(-3), Some(3)).to_string(),
            "i8 in -3..=3"
        );
    }
}
