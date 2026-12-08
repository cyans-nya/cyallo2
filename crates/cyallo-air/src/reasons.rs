//! Why a check failed, as typed values that an [`crate::error::AirError`]
//! carries and shows.

use std::fmt;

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
    CallsProc { name: Option<String> },
    /// Uses an operator whose `impl` for a type is a `proc` (Q35.4).
    ProcOperator { op: String, ty: String },
    /// Reads or writes through a pointer another may change through.
    ThroughPointer { ty: String },
    /// Takes `&mut` to data that isn't plain (Q29).
    MutToNonPlain { ty: String },
    /// Makes a call that runs the `proc` given as its argument, counted
    /// from 0.
    RunsGivenProc { arg: u32 },
}

impl fmt::Display for Impurity {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Allocates => f.write_str(
                "allocate on the collected heap: a new object's identity can be observed",
            ),
            Self::CallsProc { name: Some(name) } => write!(f, "call the `proc` `{name}`"),
            Self::CallsProc { name: None } => f.write_str("call a `proc` it wasn't given"),
            Self::ProcOperator { op, ty } => {
                write!(f, "use `{op}` on `{ty}`, whose `impl` is a `proc`")
            }
            Self::ThroughPointer { ty } => {
                write!(
                    f,
                    "read or write through `{ty}`: another pointer may change it"
                )
            }
            Self::MutToNonPlain { ty } => {
                write!(f, "take `&mut` to `{ty}`, which isn't plain data")
            }
            Self::RunsGivenProc { arg } => write!(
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
    /// A field whose type isn't `Copy`.
    Field {
        name: String,
        ty: String,
    },
}

impl fmt::Display for NotCopy {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotPlain => f.write_str("it isn't plain data"),
            Self::HasDrop => f.write_str("it has a destructor (`Drop`)"),
            Self::Field { name, ty } => {
                write!(f, "its field `{name}` is a `{ty}`, which isn't `Copy`")
            }
        }
    }
}

/// Why a trait can't be a trait object.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NotDyn {
    /// A `const` member, which an object has no value for.
    ConstMember { name: String },
}

impl fmt::Display for NotDyn {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ConstMember { name } => write!(
                f,
                "its member `{name}` is a `const`, which a trait object has no value for"
            ),
        }
    }
}

/// Why a literal can't build a type here.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NoLiteral {
    /// A variant with no payload, or one that isn't a record.
    NoRecord { variant: String },
    /// The type isn't a record, object or view.
    NotRecord,
    /// It has fields hidden here.
    Hidden { fields: Vec<String> },
    /// Another component's record that may gain fields (`_`).
    MayGrow,
}

impl fmt::Display for NoLiteral {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoRecord { variant } => {
                write!(f, "its variant `{variant}` doesn't hold a record")
            }
            Self::NotRecord => f.write_str("it isn't a record, object or view"),
            Self::Hidden { fields } => {
                let (noun, verb) = if fields.len() == 1 {
                    ("field", "is")
                } else {
                    ("fields", "are")
                };
                write!(f, "its {noun} ")?;
                for (i, name) in fields.iter().enumerate() {
                    if i > 0 {
                        f.write_str(", ")?;
                    }
                    write!(f, "`{name}`")?;
                }
                write!(
                    f,
                    " {verb} hidden here, so only its own routines, `FromList` or `FromFields` build it"
                )
            }
            Self::MayGrow => f.write_str(
                "it may gain fields (`_`), so other components don't build it with a literal",
            ),
        }
    }
}
