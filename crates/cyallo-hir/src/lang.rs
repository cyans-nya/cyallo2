//! Lang items, lang fields and desugaring markers: what generated code
//! refers to, and which desugaring generated it.
//!
//! A lang item is a fixed item the compiler knows directly. It is never a
//! name to look up, so a user's own `Range` or `IntoIterator` cannot change
//! what a range literal or a `for` loop means (`docs/design_note.md`,
//! "HIR"). Names follow Rust's until Cyallo's `core` is designed.

use std::fmt;

/// Declares [`LangDecl`]: each variant and its name in the attribute.
macro_rules! lang_decls {
    ($($variant:ident = $name:literal,)*) => {
        /// An item of `core` marked `#[lang = "Name"]`: every one the
        /// compiler knows. A [`LangItem`] is one of these or a member of
        /// one.
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
        pub enum LangDecl {
            $(
                #[doc = concat!("`#[lang = \"", $name, "\"]`.")]
                $variant,
            )*
        }

        impl LangDecl {
            /// Every one.
            pub const ALL: &'static [LangDecl] = &[$(Self::$variant,)*];

            /// The name in the attribute.
            pub fn name(self) -> &'static str {
                match self {
                    $(Self::$variant => $name,)*
                }
            }
        }
    };
}

lang_decls! {
    From = "From",
    Number = "Number",
    Numeric = "Numeric",
    Int = "Int",
    Vec = "Vec",
    Box = "Box",
    Sized = "Sized",
    Plain = "Plain",
    Owned = "Owned",
    Send = "Send",
    Sync = "Sync",
    Copy = "Copy",
    FromList = "FromList",
    FromFields = "FromFields",
    Result = "Result",
    Fixed = "Fixed",
    Drop = "Drop",
    Option = "Option",
    Iterator = "Iterator",
    IntoIterator = "IntoIterator",
    Range = "Range",
    RangeInclusive = "RangeInclusive",
    RangeFrom = "RangeFrom",
    RangeTo = "RangeTo",
    RangeToInclusive = "RangeToInclusive",
    RangeFull = "RangeFull",
    Try = "Try",
    ControlFlow = "ControlFlow",
    FromResidual = "FromResidual",
    PartialEq = "PartialEq",
    Eq = "Eq",
    PartialOrd = "PartialOrd",
    Ord = "Ord",
    Add = "Add",
    Sub = "Sub",
    Mul = "Mul",
    Div = "Div",
    Rem = "Rem",
    BitAnd = "BitAnd",
    BitOr = "BitOr",
    BitXor = "BitXor",
    Shl = "Shl",
    Shr = "Shr",
    Neg = "Neg",
    Not = "Not",
    AddAssign = "AddAssign",
    SubAssign = "SubAssign",
    MulAssign = "MulAssign",
    DivAssign = "DivAssign",
    RemAssign = "RemAssign",
    BitAndAssign = "BitAndAssign",
    BitOrAssign = "BitOrAssign",
    BitXorAssign = "BitXorAssign",
    ShlAssign = "ShlAssign",
    ShrAssign = "ShrAssign",
    Index = "Index",
    IndexMut = "IndexMut",
    Deref = "Deref",
    DerefMut = "DerefMut",
    Step = "Step",
    Truncate = "truncate",
    Exact = "exact",
}

impl fmt::Display for LangDecl {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

/// A core item that desugared code refers to.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum LangItem {
    /// `IntoIterator::into_iter`, called on the value a `for` loop iterates.
    IntoIter,
    /// `Iterator::next`, called on each turn of a `for` loop.
    Next,
    /// `Option::Some`, matched on the result of `next`.
    Some,
    /// `Option::None`, matched on the result of `next`.
    None,
    /// `Range`, for `a..b`: fields `start` and `end`.
    Range,
    /// `RangeInclusive`, for `a..=b`: fields `start` and `last`.
    RangeInclusive,
    /// `RangeFrom`, for `a..`: field `start`.
    RangeFrom,
    /// `RangeTo`, for `..b`: field `end`.
    RangeTo,
    /// `RangeToInclusive`, for `..=b`: field `last`.
    RangeToInclusive,
    /// `RangeFull`, for `..`: no fields.
    RangeFull,
    /// `Try::branch`, called on the operand of `?`.
    TryBranch,
    /// `ControlFlow::Continue`, matched on the result of `branch`: the
    /// value `?` gives.
    ControlFlowContinue,
    /// `ControlFlow::Break`, matched on the result of `branch`: the
    /// residual `?` returns.
    ControlFlowBreak,
    /// `FromResidual::from_residual`, called on the residual before `?`
    /// returns it.
    FromResidual,
}

impl LangItem {
    /// The name tools show for the item, following Rust's.
    pub fn name(self) -> &'static str {
        match self {
            Self::IntoIter => "IntoIterator::into_iter",
            Self::Next => "Iterator::next",
            Self::Some => "Some",
            Self::None => "None",
            Self::Range => "Range",
            Self::RangeInclusive => "RangeInclusive",
            Self::RangeFrom => "RangeFrom",
            Self::RangeTo => "RangeTo",
            Self::RangeToInclusive => "RangeToInclusive",
            Self::RangeFull => "RangeFull",
            Self::TryBranch => "Try::branch",
            Self::ControlFlowContinue => "ControlFlow::Continue",
            Self::ControlFlowBreak => "ControlFlow::Break",
            Self::FromResidual => "FromResidual::from_residual",
        }
    }
}

impl fmt::Display for LangItem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

/// A field of a lang item, named in generated literals.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum LangField {
    /// `start`: the first value of a range.
    Start,
    /// `end`: the excluded end of a half-open range.
    End,
    /// `last`: the included end of an inclusive range.
    Last,
}

impl LangField {
    /// The field name, as Rust's `core::range` types spell it.
    pub fn name(self) -> &'static str {
        match self {
            Self::Start => "start",
            Self::End => "end",
            Self::Last => "last",
        }
    }
}

impl fmt::Display for LangField {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

/// Which desugaring generated a node. Diagnostics use it to talk about the
/// code the user wrote instead of the code generated from it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Desugaring {
    /// `for pat in expr body`.
    ForLoop,
    /// `while cond body`, the condition without `let`.
    WhileLoop,
    /// `while let pat = expr body`, or a `while` whose `&&` chain has a
    /// `let`.
    WhileLet,
    /// A range literal such as `a..b`.
    RangeLiteral,
    /// The `?` operator, `expr?`.
    QuestionMark,
    /// The chain operator, `a |> f($)`.
    Pipe,
}

impl Desugaring {
    /// A short name, for printing.
    pub fn name(self) -> &'static str {
        match self {
            Self::ForLoop => "for",
            Self::WhileLoop => "while",
            Self::WhileLet => "while-let",
            Self::RangeLiteral => "range",
            Self::QuestionMark => "question-mark",
            Self::Pipe => "pipe",
        }
    }
}
