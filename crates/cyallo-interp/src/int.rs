//! Integers in registers. A signed integer is kept sign-extended to 64
//! bits and an unsigned one zero-extended, so a register is always a
//! value of its type; arithmetic converts in, computes checked, and
//! converts back.

/// An integer type a register can hold.
pub(crate) trait IntReg: Copy {
    /// The value a register holds.
    fn from_reg(bits: u64) -> Self;
    /// The register for a value.
    fn to_reg(self) -> u64;
    /// `self + other`, `None` on overflow.
    fn add(self, other: Self) -> Option<Self>;
    /// `self - other`, `None` on overflow.
    fn sub(self, other: Self) -> Option<Self>;
    /// `self * other`, `None` on overflow.
    fn mul(self, other: Self) -> Option<Self>;
    /// `self / other`, `None` on overflow; the divisor is not zero.
    fn div(self, other: Self) -> Option<Self>;
    /// `self % other`, `None` on overflow; the divisor is not zero.
    fn rem(self, other: Self) -> Option<Self>;
    /// `self << by`, `None` if `by` is not below the width.
    fn shl(self, by: u64) -> Option<Self>;
    /// `self >> by`, arithmetic for a signed type, `None` if `by` is not
    /// below the width.
    fn shr(self, by: u64) -> Option<Self>;
}

macro_rules! int_reg {
    ($($t:ty => $via:ty),*) => {$(
        impl IntReg for $t {
            #[inline(always)]
            fn from_reg(bits: u64) -> Self {
                bits as $t
            }
            #[inline(always)]
            fn to_reg(self) -> u64 {
                self as $via as u64
            }
            #[inline(always)]
            fn add(self, other: Self) -> Option<Self> {
                self.checked_add(other)
            }
            #[inline(always)]
            fn sub(self, other: Self) -> Option<Self> {
                self.checked_sub(other)
            }
            #[inline(always)]
            fn mul(self, other: Self) -> Option<Self> {
                self.checked_mul(other)
            }
            #[inline(always)]
            fn div(self, other: Self) -> Option<Self> {
                self.checked_div(other)
            }
            #[inline(always)]
            fn rem(self, other: Self) -> Option<Self> {
                self.checked_rem(other)
            }
            #[inline(always)]
            fn shl(self, by: u64) -> Option<Self> {
                self.checked_shl(u32::try_from(by).ok()?)
            }
            #[inline(always)]
            fn shr(self, by: u64) -> Option<Self> {
                self.checked_shr(u32::try_from(by).ok()?)
            }
        }
    )*};
}

int_reg!(
    i8 => i64,
    i16 => i64,
    i32 => i64,
    i64 => i64,
    u8 => u64,
    u16 => u64,
    u32 => u64,
    u64 => u64
);
