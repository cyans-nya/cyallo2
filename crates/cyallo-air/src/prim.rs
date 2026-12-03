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
}

impl fmt::Display for Prim {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

#[cfg(test)]
mod tests {
    use super::Prim;

    #[test]
    fn the_table_and_the_enum_agree() {
        assert_eq!(Prim::ALL.len(), Prim::INFO.len());
        for (i, &p) in Prim::ALL.iter().enumerate() {
            assert_eq!(p as usize, i);
            assert_eq!(Prim::from_name(p.name()), Some(p));
        }
    }
}
