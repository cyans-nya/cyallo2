//! Typed MIR diagnostics: moves, borrows and `match` exhaustiveness.

use smol_str::SmolStr;
use std::fmt;

use cyallo_air::ThreadError;
use cyallo_air::program::FileId;
use cyallo_lexer::Span;

/// What a value was moved out from behind.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Behind {
    /// A reference, `&T` or `&mut T`.
    Reference,
    /// A `gc`, `rc` or other pointer.
    Pointer,
    /// An element of an array or slice.
    Index,
}

impl Behind {
    fn describe(self) -> &'static str {
        match self {
            Self::Reference => "a reference",
            Self::Pointer => "a pointer",
            Self::Index => "an array or slice",
        }
    }
}

/// What an access that conflicts with a loan does (`docs/borrow_check.md`,
/// B2.2).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Access {
    /// Reads it: copies it, or tests it.
    Use,
    /// Moves out of it.
    Move,
    /// Borrows it as `&`.
    BorrowShared,
    /// Borrows it as `&mut`, or uses a two-phase `&mut` of it.
    BorrowMut,
    /// Sets it.
    Assign,
    /// Its storage ends: it goes out of scope.
    StorageEnd,
    /// Drops it.
    Drop,
    /// A gc effect, which may change every `gc` object (B5.1).
    GcEffect(GcEffect),
}

/// What a gc effect does (`docs/borrow_check.md`, B5.1).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GcEffect {
    /// Calls a `proc`, a `proc` value, or an object's method.
    Call,
    /// Calls a `fn` in a way that makes it act as a `proc` (Q29).
    ImpureCall,
    /// Sets or deletes an object's property.
    Prop,
    /// Writes through a `gc` or `rc` pointer.
    Write,
    /// Borrows as `&mut` through a `gc` or `rc` pointer.
    BorrowMut,
    /// Drops a value that isn't plain.
    Drop,
}

impl GcEffect {
    fn describe(self) -> &'static str {
        match self {
            Self::Call => "a `proc` call",
            Self::ImpureCall => "a `fn` call that acts as a `proc`",
            Self::Prop => "a change to an object's properties",
            Self::Write => "a write through a `gc` or `rc` pointer",
            Self::BorrowMut => "a `&mut` borrow through a `gc` or `rc` pointer",
            Self::Drop => "a drop of a value that isn't plain",
        }
    }
}

/// What a loan lends.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LoanKind {
    /// A `&`, or a two-phase `&mut` not used yet.
    Shared,
    /// A `&mut`.
    Mutable,
}

/// A change `mut` or a `&` forbids (B2.5).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Change {
    /// Setting it.
    Assign,
    /// Borrowing it as `&mut`.
    BorrowMut,
}

/// Why a place can't be changed (B2.5).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Immutable {
    /// It is reached through a `&`.
    Shared,
    /// This variable of the user's isn't declared `mut`.
    Local(SmolStr),
    /// It is part of the value a `|>` pipes, `$`, which is never `mut`.
    Piped,
}

/// A region a lifetime error names (B1.7).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RegionName {
    /// `'a`, from the signature.
    Named(SmolStr),
    /// An elided lifetime of a parameter, numbered from 1.
    Elided(u32),
    /// `'body`, what a text literal lives for (B1.4).
    Body,
    /// What a `fn` or `proc` value bounded by no lifetime may borrow:
    /// nothing (Q45.5).
    Owned,
    /// What a closure captured under a name, inside its body.
    Captured(SmolStr),
    /// A lifetime a routine type leaves bound (B4.5).
    Bound,
    /// What a type parameter borrows, by its name.
    Param(SmolStr),
    /// What `Self` borrows.
    SelfType,
    /// What an associated type the body can't see into borrows.
    Associated,
}

impl fmt::Display for RegionName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Named(name) => write!(f, "`{name}`"),
            Self::Elided(n) => write!(f, "`'{n}`"),
            Self::Body => write!(f, "this body"),
            Self::Owned => write!(f, "every lifetime"),
            Self::Captured(name) => write!(f, "the captured `{name}`"),
            Self::Bound => write!(f, "a lifetime the routine type leaves free"),
            Self::Param(name) => write!(f, "`{name}`"),
            Self::SelfType => write!(f, "`Self`"),
            Self::Associated => write!(f, "an associated type"),
        }
    }
}

/// A problem found while building or checking MIR.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum MirError {
    /// A value used after it was moved, on some path to the use.
    #[error("{} is used after it was moved", Named(.name))]
    UseAfterMove {
        /// The file.
        file: FileId,
        /// The use.
        span: Span,
        /// The variable, as written; `None` for a temporary value.
        name: Option<SmolStr>,
        /// Where it was moved.
        moved: Span,
    },
    /// A variable read where, on some path to the read, it isn't set.
    #[error("{} is read where it may not be set yet", Named(.name))]
    Uninitialized {
        /// The file.
        file: FileId,
        /// The read.
        span: Span,
        /// The variable, as written; `None` for a temporary value.
        name: Option<SmolStr>,
    },
    /// A value that isn't `Copy` moved out from behind a reference,
    /// pointer or index, which would leave a hole there.
    #[error(
        "a `{ty}` can't be moved out from behind {}: it isn't `Copy`",
        .behind.describe()
    )]
    MoveOutOfBorrow {
        /// The file.
        file: FileId,
        /// The move.
        span: Span,
        /// What it is behind.
        behind: Behind,
        /// Its type, as Cyallo writes it.
        ty: SmolStr,
    },
    /// A `fn` closure reads a variable that isn't `Copy`: it captures by
    /// copy, so it may hold only what can be copied.
    #[error(
        "this `fn` closure captures `{name}` by copy, but a `{ty}` isn't `Copy`; a `proc` closure can take it by value"
    )]
    CaptureNotCopy {
        /// The file.
        file: FileId,
        /// The closure.
        span: Span,
        /// The variable, as written.
        name: SmolStr,
        /// Its type, as Cyallo writes it.
        ty: SmolStr,
    },
    /// An access that conflicts with a loan still in scope (B2.3).
    #[error("{}", borrowed_message(.name, *.access, *.loan))]
    Borrowed {
        /// The file.
        file: FileId,
        /// The access.
        span: Span,
        /// The place, as written; `None` for a temporary value.
        name: Option<SmolStr>,
        /// What the access does.
        access: Access,
        /// What the loan lends.
        loan: LoanKind,
        /// Where the loan was made.
        borrowed: Span,
        /// A later use that keeps the loan in scope, if one was found.
        later: Option<Span>,
    },
    /// A reference into a `gc` or `rc` object still held where its routine
    /// returns (B5.4).
    #[error(
        "reference into a `gc` or `rc` object can't leave the routine that made it: return a copy, or the pointer"
    )]
    GcEscapes {
        /// The file.
        file: FileId,
        /// Where the reference was made.
        span: Span,
    },
    /// A reference into a `gc` object that would outlive the statement it
    /// was made in, which holds the object (B5.5).
    #[error(
        "reference into a `gc` object lasts only until the end of its statement: copy the value out, or keep the pointer to the object"
    )]
    GcLoanOutlives {
        /// The file.
        file: FileId,
        /// Where the reference was made.
        span: Span,
    },
    /// A change to a place that isn't declared `mut`, or that is behind a
    /// `&` (B2.5).
    #[error("{}", not_mutable(.name, *.change, .why))]
    NotMutable {
        /// The file.
        file: FileId,
        /// The change.
        span: Span,
        /// The place, as written; `None` for a temporary value.
        name: Option<SmolStr>,
        /// What the change is.
        change: Change,
        /// Why the place can't change.
        why: Immutable,
    },
    /// A region from outside the body that must outlive another it isn't
    /// known to (B1.7).
    #[error("{}", too_short(.longer, .shorter))]
    LifetimeTooShort {
        /// The file.
        file: FileId,
        /// The code that needs it.
        span: Span,
        /// The region that must outlive `shorter`.
        longer: RegionName,
        /// The region it must outlive.
        shorter: RegionName,
    },
    /// A trait `impl`'s method that assumes a fact its trait's method
    /// doesn't give (B4.6).
    #[error(
        "this `impl`'s method assumes {longer} outlives {shorter}, which its trait's method doesn't give"
    )]
    ImplAssumesMore {
        /// The file.
        file: FileId,
        /// The method.
        span: Span,
        /// The region it assumes outlives `shorter`.
        longer: RegionName,
        /// The region it assumes is outlived.
        shorter: RegionName,
    },
    /// A `Drop` impl whose header writes a fact its self type doesn't
    /// imply: a value is dropped wherever it ends, where nothing proves
    /// it (B4.6).
    #[error("this `Drop` impl assumes {longer} outlives {shorter}, which its type doesn't imply")]
    DropAssumesMore {
        /// The file.
        file: FileId,
        /// The `drop` method.
        span: Span,
        /// The region it assumes outlives `shorter`.
        longer: RegionName,
        /// The region it assumes is outlived.
        shorter: RegionName,
    },
    /// An elided lifetime of a result that no rule of elision gives one
    /// (B4.2).
    #[error("missing lifetime: elision gives the result's reference none, so it needs a name")]
    ElisionNeedsName {
        /// The file.
        file: FileId,
        /// The routine.
        span: Span,
    },
    /// A `match` that doesn't cover every value.
    #[error("this `match` doesn't cover {}", patterns(.missing))]
    NonExhaustive {
        /// The file.
        file: FileId,
        /// The value matched.
        span: Span,
        /// Patterns of values no arm covers, as Cyallo writes them.
        missing: Vec<SmolStr>,
    },
    /// A `let` pattern, or a parameter's, that some value doesn't match.
    #[error("this pattern must match every value, and doesn't match {}", patterns(.missing))]
    RefutableLet {
        /// The file.
        file: FileId,
        /// The pattern.
        span: Span,
        /// Patterns of values it doesn't match.
        missing: Vec<SmolStr>,
    },
}

impl MirError {
    /// Whether this is a warning. None is yet.
    pub fn is_warning(&self) -> bool {
        false
    }

    /// The file and range the problem is about.
    pub fn place(&self) -> Option<(FileId, Span)> {
        match *self {
            Self::UseAfterMove { file, span, .. }
            | Self::Uninitialized { file, span, .. }
            | Self::MoveOutOfBorrow { file, span, .. }
            | Self::CaptureNotCopy { file, span, .. }
            | Self::Borrowed { file, span, .. }
            | Self::NotMutable { file, span, .. }
            | Self::LifetimeTooShort { file, span, .. }
            | Self::ImplAssumesMore { file, span, .. }
            | Self::DropAssumesMore { file, span, .. }
            | Self::ElisionNeedsName { file, span }
            | Self::GcEscapes { file, span }
            | Self::GcLoanOutlives { file, span }
            | Self::NonExhaustive { file, span, .. }
            | Self::RefutableLet { file, span, .. } => Some((file, span)),
        }
    }
}

/// What is left to fix before the program can be used.
pub fn to_fix(errors: usize) -> impl fmt::Display {
    fmt::from_fn(move |f| match errors {
        1 => f.write_str("the program has an error to fix first"),
        _ => write!(f, "the program has {errors} errors to fix first"),
    })
}

/// Each item on an indented line of its own, after a message.
pub fn listed<T: fmt::Display>(items: &[T]) -> impl fmt::Display {
    fmt::from_fn(move |f| {
        for item in items {
            write!(f, "\n  {item}")?;
        }
        Ok(())
    })
}

/// Why `name` can't be used as `access` says while a `loan` of it lasts.
fn borrowed_message(name: &Option<SmolStr>, access: Access, loan: LoanKind) -> impl fmt::Display {
    fmt::from_fn(move |f| {
        let name = Named(name);
        match (access, loan) {
            (Access::Use, _) => {
                write!(f, "{name} can't be used while it is borrowed as mutable")
            }
            (Access::Move, _) => write!(f, "{name} can't be moved while it is borrowed"),
            (Access::BorrowShared, _) => write!(
                f,
                "{name} can't be borrowed as shared while it is borrowed as mutable"
            ),
            (Access::BorrowMut, LoanKind::Shared) => write!(
                f,
                "{name} can't be borrowed as mutable while it is borrowed as shared"
            ),
            (Access::BorrowMut, LoanKind::Mutable) => write!(
                f,
                "{name} can't be borrowed as mutable more than once at a time"
            ),
            (Access::Assign, _) => {
                write!(f, "{name} can't be assigned while it is borrowed")
            }
            (Access::StorageEnd, _) => write!(
                f,
                "{name} doesn't live long enough: it is still borrowed where it goes out of scope"
            ),
            (Access::Drop, _) => write!(f, "{name} is dropped while it is still borrowed"),
            (Access::GcEffect(effect), _) => write!(
                f,
                "reference into a `gc` object used after {}",
                effect.describe()
            ),
        }
    })
}

/// Why `name` can't be changed.
fn not_mutable(name: &Option<SmolStr>, change: Change, why: &Immutable) -> impl fmt::Display {
    fmt::from_fn(move |f| {
        let what = match change {
            Change::Assign => "assigned",
            Change::BorrowMut => "borrowed as mutable",
        };
        let place = Named(name);
        match why {
            Immutable::Shared => {
                write!(f, "{place} can't be {what}: it is behind a `&` reference")
            }
            Immutable::Local(base) if name.as_ref() == Some(base) && change == Change::Assign => {
                write!(f, "{place} is assigned twice, but isn't declared `mut`")
            }
            Immutable::Local(base) => {
                write!(f, "{place} can't be {what}: `{base}` isn't declared `mut`")
            }
            Immutable::Piped => write!(
                f,
                "{place} can't be {what}: the value `|>` pipes is never `mut`"
            ),
        }
    })
}

/// Why `longer` doesn't outlive `shorter` as it must.
fn too_short(longer: &RegionName, shorter: &RegionName) -> impl fmt::Display {
    fmt::from_fn(move |f| {
        match (longer, shorter) {
        (RegionName::Body, _) => write!(
            f,
            "a text literal lives only as long as this body, so it can't outlive {shorter}"
        ),
        (RegionName::Bound, _) | (_, RegionName::Bound) => f.write_str(
            "this routine isn't general enough for its type: it needs lifetimes related that the type leaves free",
        ),
        (_, RegionName::Owned) => write!(
            f,
            "{longer} would have to outlive every lifetime: a `fn` or `proc` value here may borrow nothing"
        ),
        _ => write!(
            f,
            "lifetime may not live long enough: {longer} must outlive {shorter}"
        ),
    }
    })
}

/// `a`, `a and b`, or `a, b, c and 2 more`, each in backticks.
fn patterns(missing: &[SmolStr]) -> String {
    /// How many patterns a message names before counting the rest.
    const SHOWN: usize = 3;
    let quoted: Vec<String> = missing
        .iter()
        .take(SHOWN)
        .map(|m| format!("`{m}`"))
        .collect();
    let rest = missing.len().saturating_sub(SHOWN);
    match (quoted.as_slice(), rest) {
        ([one], 0) => format!("pattern {one}"),
        ([init @ .., last], 0) => format!("patterns {} and {last}", init.join(", ")),
        (shown, rest) => format!("patterns {} and {rest} more", shown.join(", ")),
    }
}

/// A place as a message names it: `None` is a temporary value.
struct Named<'a>(&'a Option<SmolStr>);

impl fmt::Display for Named<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.0 {
            Some(name) => write!(f, "`{name}`"),
            None => f.write_str("a temporary value"),
        }
    }
}

/// Why a program's MIR wasn't built.
#[derive(Debug, thiserror::Error)]
pub enum BuildError {
    /// The analysis found errors; MIR is built only from a checked
    /// program.
    #[error("not built: {}", to_fix(*.errors))]
    Unchecked {
        /// How many.
        errors: usize,
    },
    /// The thread to build on couldn't be started.
    #[error(transparent)]
    Thread(#[from] ThreadError),
}
