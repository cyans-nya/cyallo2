//! Why a check failed, as typed values that an [`crate::error::AirError`]
//! carries and shows.

use std::fmt;

use cyallo_lexer::Symbol;

use crate::types::TyId;
use crate::words::Shown;

/// What a pattern is, when it can't match the type it meets.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PatternKind {
    /// A variant pattern holding this many elements, where the variant
    /// holds none.
    Payload(usize),
    /// A variant, where a type is matched.
    Variant,
    /// A type's name, where a value is matched.
    Type,
    /// A record pattern.
    Record,
    /// A tuple pattern of exactly this many elements.
    Tuple(usize),
    /// A tuple pattern of at least this many elements.
    TupleAtLeast(usize),
}

impl fmt::Display for PatternKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Payload(n) => write!(f, "a payload of {n}"),
            Self::Variant => f.write_str("a variant"),
            Self::Type => f.write_str("a type"),
            Self::Record => f.write_str("a record"),
            Self::Tuple(n) => write!(f, "a tuple of {n}"),
            Self::TupleAtLeast(n) => write!(f, "a tuple of at least {n}"),
        }
    }
}

/// What a name in type position names instead of a type, when the name
/// is also a built-in type's, as `f64` with a `proc f64` in scope.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Hider {
    /// A `fn` or `proc` that builds no type.
    Routine,
    /// A `const` whose value is not a type.
    Value,
    /// Another item.
    Item,
    /// A generic or `const` parameter that is a value.
    Parameter,
    /// A local binding, or `self`.
    Binding,
    /// A variant.
    Variant,
    /// A module.
    Module,
    /// A component.
    Component,
}

impl fmt::Display for Hider {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Routine => "routine",
            Self::Value => "`const` value",
            Self::Item => "item",
            Self::Parameter => "parameter",
            Self::Binding => "binding",
            Self::Variant => "variant",
            Self::Module => "module",
            Self::Component => "component",
        })
    }
}

/// What a `fn` or `const` does that makes it impure (Q36).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Impurity {
    /// Allocates on the collected heap.
    Allocates,
    /// Calls a `proc`: the named one, or one it wasn't given.
    CallsProc { name: Option<Symbol> },
    /// Uses an operator whose `impl` for a type is a `proc` (Q35.4).
    ProcOperator { op: &'static str, ty: TyId },
    /// Reads or writes through a pointer another may change through.
    ThroughPointer { ty: TyId },
    /// Takes `&mut` to data that isn't plain (Q29).
    MutToNonPlain { ty: TyId },
    /// Makes a call that runs the `proc` given as its argument, counted
    /// from 0.
    RunsGivenProc { arg: u32 },
}

impl fmt::Display for Shown<'_, Impurity> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let words = self.words;
        match self.what {
            Impurity::Allocates => f.write_str(
                "allocate on the collected heap: a new object's identity can be observed",
            ),
            Impurity::CallsProc { name: Some(name) } => {
                write!(f, "call the `proc` `{}`", words.name(*name))
            }
            Impurity::CallsProc { name: None } => f.write_str("call a `proc` it wasn't given"),
            Impurity::ProcOperator { op, ty } => {
                write!(
                    f,
                    "use `{op}` on `{}`, whose `impl` is a `proc`",
                    words.ty(*ty)
                )
            }
            Impurity::ThroughPointer { ty } => {
                write!(
                    f,
                    "read or write through `{}`: another pointer may change it",
                    words.ty(*ty)
                )
            }
            Impurity::MutToNonPlain { ty } => {
                write!(
                    f,
                    "take `&mut` to `{}`, which isn't plain data",
                    words.ty(*ty)
                )
            }
            Impurity::RunsGivenProc { arg } => write!(
                f,
                "make this call, which runs the `proc` given as its argument {}",
                arg + 1
            ),
        }
    }
}

/// Why a type can't be `Copy` (Q45.7).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NotCopy {
    NotPlain,
    HasDrop,
    /// A variant whose payload isn't `Copy`.
    Variant {
        name: Symbol,
        ty: TyId,
    },
    /// A field whose type isn't `Copy`.
    Field {
        name: Symbol,
        ty: TyId,
    },
}

impl fmt::Display for Shown<'_, NotCopy> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.what {
            NotCopy::NotPlain => f.write_str("it isn't plain data"),
            NotCopy::HasDrop => f.write_str("it has a destructor (`Drop`)"),
            NotCopy::Variant { name, ty } => write!(
                f,
                "its variant `{}` holds a `{}`, which isn't `Copy`",
                self.words.name(*name),
                self.words.ty(*ty)
            ),
            NotCopy::Field { name, ty } => write!(
                f,
                "its field `{}` is a `{}`, which isn't `Copy`",
                self.words.name(*name),
                self.words.ty(*ty)
            ),
        }
    }
}

/// Why a trait can't be a trait object.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NotDyn {
    /// A `const` member, which an object has no value for.
    ConstMember { name: Symbol },
}

impl fmt::Display for Shown<'_, NotDyn> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.what {
            NotDyn::ConstMember { name } => write!(
                f,
                "its member `{}` is a `const`, which a trait object has no value for",
                self.words.name(*name)
            ),
        }
    }
}

/// Why a literal can't build a type here.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NoLiteral {
    /// A variant with no payload, or one that isn't a record.
    NoRecord { variant: Symbol },
    /// The type isn't a record, object or view.
    NotRecord,
    /// It has fields hidden here.
    Hidden { fields: Vec<Symbol> },
    /// Another component's record that may gain fields (`_`).
    MayGrow,
}

impl fmt::Display for Shown<'_, NoLiteral> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.what {
            NoLiteral::NoRecord { variant } => {
                write!(
                    f,
                    "its variant `{}` doesn't hold a record",
                    self.words.name(*variant)
                )
            }
            NoLiteral::NotRecord => f.write_str("it isn't a record, object or view"),
            NoLiteral::Hidden { fields } => {
                let (noun, verb) = if fields.len() == 1 {
                    ("field", "is")
                } else {
                    ("fields", "are")
                };
                write!(f, "its {noun} ")?;
                f.write_str(&self.words.names(fields))?;
                write!(
                    f,
                    " {verb} hidden here, so only its own routines, `FromList` or `FromFields` build it"
                )
            }
            NoLiteral::MayGrow => f.write_str(
                "it may gain fields (`_`), so other components don't build it with a literal",
            ),
        }
    }
}
