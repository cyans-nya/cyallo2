//! The integers from one value to another, and what arithmetic on them
//! can give: how lowering tells an overflow check that can't fail (Q61.5).
//!
//! The values are exact, not wrapped to a register's 64 bits, so a result
//! outside a type's values shows as one.

use cyallo_hir::hir::BinaryOp;

/// How many values a register's 64 bits tell apart.
const REGISTER_VALUES: i128 = 1 << u64::BITS;

/// The integers from `first` to `last`, both included; never empty.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Interval {
    pub(crate) first: i128,
    pub(crate) last: i128,
}

impl Interval {
    /// `value` alone.
    pub(crate) const fn only(value: i128) -> Self {
        Self {
            first: value,
            last: value,
        }
    }

    /// From the least of `values` to the greatest.
    fn around(values: [i128; 4]) -> Self {
        let [a, b, c, d] = values;
        Self {
            first: a.min(b).min(c).min(d),
            last: a.max(b).max(c).max(d),
        }
    }

    /// The smallest interval that has both.
    fn join(self, other: Self) -> Self {
        Self {
            first: self.first.min(other.first),
            last: self.last.max(other.last),
        }
    }

    /// The values both have, if any.
    fn meet(self, other: Self) -> Option<Self> {
        let first = self.first.max(other.first);
        let last = self.last.min(other.last);
        (first <= last).then_some(Self { first, last })
    }

    /// True if every value of `other` is one of these.
    pub(crate) fn contains(self, other: Self) -> bool {
        self.first <= other.first && other.last <= self.last
    }

    /// True if no value of `exact` outside these is one of these once cut
    /// to 64 bits: a check of the register then finds each one.
    pub(crate) fn tells_apart(self, exact: Self) -> bool {
        exact.first > self.last - REGISTER_VALUES && exact.last < self.first + REGISTER_VALUES
    }

    /// What `x op y` can be exactly, for `x` in these and `y` in `other`,
    /// where it gives a value at all: a zero divisor doesn't. `None` for
    /// what isn't followed: a result past 128 bits, a divisor that is only
    /// zero, or an operator other than `+`, `-`, `*`, `/` and `%`.
    pub(crate) fn apply(self, op: BinaryOp, other: Self) -> Option<Self> {
        match op {
            BinaryOp::Add => Some(Self {
                first: self.first.checked_add(other.first)?,
                last: self.last.checked_add(other.last)?,
            }),
            BinaryOp::Sub => Some(Self {
                first: self.first.checked_sub(other.last)?,
                last: self.last.checked_sub(other.first)?,
            }),
            BinaryOp::Mul => Some(Self::around([
                self.first.checked_mul(other.first)?,
                self.first.checked_mul(other.last)?,
                self.last.checked_mul(other.first)?,
                self.last.checked_mul(other.last)?,
            ])),
            BinaryOp::Div => {
                let below = other.meet(Self {
                    first: i128::MIN,
                    last: -1,
                });
                let above = other.meet(Self {
                    first: 1,
                    last: i128::MAX,
                });
                match (below, above) {
                    (Some(below), Some(above)) => {
                        Some(self.divided(below)?.join(self.divided(above)?))
                    }
                    (Some(part), None) | (None, Some(part)) => self.divided(part),
                    (None, None) => None,
                }
            }
            BinaryOp::Rem => {
                // Less than the divisor, no more than the dividend, and of
                // the dividend's sign.
                let largest = other.first.checked_abs()?.max(other.last.checked_abs()?);
                let most = largest.checked_sub(1).filter(|&most| most >= 0)?;
                Some(Self {
                    first: self.first.clamp(-most, 0),
                    last: self.last.clamp(0, most),
                })
            }
            BinaryOp::BitAnd
            | BinaryOp::BitOr
            | BinaryOp::BitXor
            | BinaryOp::Shl
            | BinaryOp::Shr
            | BinaryOp::And
            | BinaryOp::Or
            | BinaryOp::Eq
            | BinaryOp::Ne
            | BinaryOp::Lt
            | BinaryOp::Le
            | BinaryOp::Gt
            | BinaryOp::Ge => None,
        }
    }

    /// `x / y` for `y` in `other`, whose values all have one sign.
    fn divided(self, other: Self) -> Option<Self> {
        Some(Self::around([
            self.first.checked_div(other.first)?,
            self.first.checked_div(other.last)?,
            self.last.checked_div(other.first)?,
            self.last.checked_div(other.last)?,
        ]))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn of(first: i128, last: i128) -> Interval {
        Interval { first, last }
    }

    #[test]
    fn what_an_operation_gives_is_as_wide_as_its_results() {
        // Every pair of small intervals against every pair of their values.
        const REACH: i128 = 4;
        let ends = -REACH..=REACH;
        let all = || {
            ends.clone()
                .flat_map(|a| (a..=REACH).map(move |b| of(a, b)))
        };
        for (x, y) in all().flat_map(|x| all().map(move |y| (x, y))) {
            for (op, exact) in [
                (BinaryOp::Add, i128::checked_add as fn(_, _) -> _),
                (BinaryOp::Sub, i128::checked_sub),
                (BinaryOp::Mul, i128::checked_mul),
                (BinaryOp::Div, i128::checked_div),
                (BinaryOp::Rem, i128::checked_rem),
            ] {
                let given = x.apply(op, y);
                let mut any = false;
                for (a, b) in
                    (x.first..=x.last).flat_map(|a| (y.first..=y.last).map(move |b| (a, b)))
                {
                    let Some(value) = exact(a, b) else { continue };
                    any = true;
                    assert!(
                        given.is_some_and(|given| given.contains(Interval::only(value))),
                        "{a} {op:?} {b} = {value}, not in {given:?}"
                    );
                }
                assert_eq!(any, given.is_some(), "{x:?} {op:?} {y:?}");
            }
        }
    }

    #[test]
    fn a_result_past_128_bits_is_not_followed() {
        let u64s = of(0, i128::from(u64::MAX));
        assert_eq!(u64s.apply(BinaryOp::Mul, u64s), None);
        let i64s = of(i128::from(i64::MIN), i128::from(i64::MAX));
        assert_eq!(
            i64s.apply(BinaryOp::Mul, i64s),
            Some(of(-(1 << 126) + (1 << 63), 1 << 126))
        );
    }

    #[test]
    fn a_result_that_wraps_back_into_the_range_is_not_told_apart() {
        let percent = of(0, 100);
        assert!(percent.tells_apart(of(-100, 10_000)));
        assert!(percent.tells_apart(of(101 - REGISTER_VALUES, REGISTER_VALUES - 1)));
        assert!(!percent.tells_apart(of(100 - REGISTER_VALUES, 0)));
        assert!(!percent.tells_apart(of(0, REGISTER_VALUES)));
        // `u64 in 1..`: the largest plus two is 1 again.
        let some = of(1, i128::from(u64::MAX));
        assert!(!some.tells_apart(some.apply(BinaryOp::Add, some).unwrap()));
    }
}
