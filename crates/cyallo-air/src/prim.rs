//! The built-in types (Q41.1): one table that every stage asks, so no
//! stage matches on a primitive's name.
//!
//! They are Rust's primitive types without `str`, the text types `utf8`
//! and `utf16`, `string`, `type`, the type of types (Q17.6, Q23.8), and
//! `never`, the type of expressions that don't finish (Q28). `Utf8` and
//! `Utf16` are named types in `core`, not built in.

use std::fmt;

/// What kind of value a primitive holds.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum PrimClass {
    /// `bool`.
    Bool,
    /// `char`, a Unicode scalar value.
    Char,
    /// A signed integer.
    Signed,
    /// An unsigned integer.
    Unsigned,
    /// A float.
    Float,
    /// Text whose length isn't part of its type: `string`, `utf8`, `utf16`.
    Text,
    /// `type` and `constraint`: values that exist while checking.
    Type,
    /// `never`.
    Never,
}

/// One row of the table.
struct Info {
    name: &'static str,
    class: PrimClass,
    /// The width in bits of a number, `bool` or `char`; 0 for the others.
    bits: u32,
    /// True if a value's size is known from its type (Q41.2): `Sized`.
    sized: bool,
}

/// Declares [`Prim`] and its table together, so they can't drift apart.
macro_rules! primitives {
    ($($variant:ident = $name:literal, $class:ident, $bits:literal, $sized:literal;)*) => {
        /// A built-in type.
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
        pub enum Prim {
            $(
                #[doc = concat!("`", $name, "`.")]
                $variant,
            )*
        }

        impl Prim {
            /// Every primitive, in the table's order.
            pub const ALL: &'static [Prim] = &[$(Prim::$variant),*];

            /// The table, by variant.
            const INFO: &'static [Info] = &[$(Info {
                name: $name,
                class: PrimClass::$class,
                bits: $bits,
                sized: $sized,
            }),*];
        }
    };
}

primitives! {
    Bool = "bool", Bool, 1, true;
    Char = "char", Char, 32, true;
    String = "string", Text, 0, false;
    Utf8 = "utf8", Text, 0, false;
    Utf16 = "utf16", Text, 0, false;
    Type = "type", Type, 0, true;
    Constraint = "constraint", Type, 0, true;
    Never = "never", Never, 0, true;
    I8 = "i8", Signed, 8, true;
    I16 = "i16", Signed, 16, true;
    I32 = "i32", Signed, 32, true;
    I64 = "i64", Signed, 64, true;
    I128 = "i128", Signed, 128, true;
    Isize = "isize", Signed, 64, true;
    U8 = "u8", Unsigned, 8, true;
    U16 = "u16", Unsigned, 16, true;
    U32 = "u32", Unsigned, 32, true;
    U64 = "u64", Unsigned, 64, true;
    U128 = "u128", Unsigned, 128, true;
    Usize = "usize", Unsigned, 64, true;
    F32 = "f32", Float, 32, true;
    F64 = "f64", Float, 64, true;
}

impl Prim {
    fn info(self) -> &'static Info {
        &Self::INFO[self as usize]
    }

    /// The primitive written `name`.
    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL.iter().copied().find(|p| p.name() == name)
    }

    /// Its name, as written.
    pub fn name(self) -> &'static str {
        self.info().name
    }

    /// What kind of value it holds.
    pub fn class(self) -> PrimClass {
        self.info().class
    }

    /// The width in bits of a number, `bool` or `char`; 0 for the others.
    pub fn bits(self) -> u32 {
        self.info().bits
    }

    /// True if its size is known from its type (Q41.2).
    pub fn is_sized(self) -> bool {
        self.info().sized
    }

    /// True for a signed or unsigned integer.
    pub fn is_int(self) -> bool {
        matches!(self.class(), PrimClass::Signed | PrimClass::Unsigned)
    }

    /// True for a signed integer.
    pub fn is_signed(self) -> bool {
        self.class() == PrimClass::Signed
    }

    /// True for a float.
    pub fn is_float(self) -> bool {
        self.class() == PrimClass::Float
    }

    /// True for an integer or a float.
    pub fn is_number(self) -> bool {
        self.is_int() || self.is_float()
    }

    /// True for `string`, `utf8` and `utf16`.
    pub fn is_text(self) -> bool {
        self.class() == PrimClass::Text
    }

    /// True for `bool` and `char`, which convert to integers.
    pub fn is_int_like(self) -> bool {
        matches!(self.class(), PrimClass::Bool | PrimClass::Char)
    }

    /// The fewest and most bits a number takes on any target: `usize` and
    /// `isize` are as wide as an address, 32 or 64 bits, and every other
    /// type is its width everywhere.
    pub fn bits_anywhere(self) -> (u32, u32) {
        match self {
            Self::Usize | Self::Isize => (32, 64),
            _ => (self.bits(), self.bits()),
        }
    }

    /// True if every value of `self` is a value of `to`, exactly and on
    /// every target: what `as` converts (Q47). `u8` widens to `i16` and
    /// `u32` to `usize`; `i8` doesn't widen to `u16`, nor `u64` to `usize`,
    /// nor `i64` to `f64`, which can't hold every `i64`. `bool` widens to
    /// every integer, `char` to one of at least 32 bits, and `u8` to
    /// `char`.
    pub fn widens_to(self, to: Self) -> bool {
        /// The bits of an `f32`'s and an `f64`'s significand.
        const SIGNIFICAND: [(Prim, u32); 2] = [(Prim::F32, 24), (Prim::F64, 53)];
        if self == to {
            return true;
        }
        let (_, most) = self.bits_anywhere();
        let (fewest, _) = to.bits_anywhere();
        match (self.class(), to.class()) {
            (PrimClass::Unsigned, PrimClass::Unsigned) | (PrimClass::Signed, PrimClass::Signed) => {
                most <= fewest
            }
            (PrimClass::Unsigned, PrimClass::Signed) => most < fewest,
            (PrimClass::Float, PrimClass::Float) => most <= fewest,
            // Every integer below 2^significand is exact; a signed type's
            // magnitude takes one bit fewer than its width.
            (PrimClass::Unsigned | PrimClass::Signed, PrimClass::Float) => {
                let magnitude = if self.is_signed() { most - 1 } else { most };
                SIGNIFICAND
                    .iter()
                    .any(|&(float, bits)| float == to && magnitude <= bits)
            }
            (PrimClass::Bool, PrimClass::Unsigned | PrimClass::Signed) => true,
            // A `char` is at most U+10FFFF, 21 bits.
            (PrimClass::Char, PrimClass::Unsigned | PrimClass::Signed) => fewest >= 32,
            (PrimClass::Unsigned, PrimClass::Char) => self == Self::U8,
            _ => false,
        }
    }
}

impl fmt::Display for Prim {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

#[cfg(test)]
mod tests {
    use super::Prim;

    /// Widening keeps every value, on every target.
    #[test]
    fn widening_keeps_every_value() {
        let widens = |from: &str, to: &str| {
            Prim::from_name(from)
                .unwrap()
                .widens_to(Prim::from_name(to).unwrap())
        };
        for (from, to) in [
            ("u8", "u16"),
            ("u8", "i16"),
            ("i8", "i64"),
            ("u32", "usize"),
            ("usize", "u64"),
            ("isize", "i64"),
            ("f32", "f64"),
            ("i32", "f64"),
            ("u16", "f32"),
            ("bool", "u8"),
            ("char", "u32"),
            ("u8", "char"),
        ] {
            assert!(widens(from, to), "{from} as {to}");
        }
        for (from, to) in [
            ("u16", "u8"),
            ("i8", "u16"),
            ("u64", "usize"),
            ("usize", "u32"),
            ("usize", "isize"),
            ("u32", "i32"),
            ("f64", "f32"),
            ("f64", "i64"),
            ("i64", "f64"),
            ("u32", "f32"),
            ("char", "u16"),
            ("u16", "char"),
        ] {
            assert!(!widens(from, to), "{from} as {to}");
        }
    }

    #[test]
    fn the_table_and_the_enum_agree() {
        assert_eq!(Prim::ALL.len(), Prim::INFO.len());
        for (i, &p) in Prim::ALL.iter().enumerate() {
            assert_eq!(p as usize, i);
            assert_eq!(Prim::from_name(p.name()), Some(p));
        }
    }
}
