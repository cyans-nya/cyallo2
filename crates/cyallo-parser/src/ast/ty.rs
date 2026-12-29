//! Type nodes.

use crate::ast::Lifetime;
use cyallo_lexer::Span;

use super::{ExprId, Ident, ItemId, List, Path, TypeId, Variant, Visibility, WorldEntry};

/// A type and its source range.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Type {
    /// What the type is.
    pub kind: TypeKind,
    /// From its first token to its last.
    pub span: Span,
}

/// The kinds of type.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TypeKind {
    /// A type that could not be parsed. A diagnostic explains it.
    Error,
    /// `a::B`, or a call of a type-building routine, `List(i32)`.
    Path {
        /// The named type or routine.
        path: Path,
        /// The `const` arguments in parentheses, if written.
        args: Option<List<ConstArg>>,
        /// `[Item = T, ..]` after it: constraints on the trait's associated
        /// `const` items (S34). Empty if not written.
        constraints: List<AssocConstraint>,
    },
    /// `<T as Trait>::Name` (S42): the associated `const` of one trait's
    /// `impl` for a type.
    Qualified {
        /// The type, `T`.
        self_ty: TypeId,
        /// The trait's path.
        trait_ref: TypeId,
        /// The `const`.
        name: Ident,
    },
    /// `(T)`.
    Paren(TypeId),
    /// `()`, `(T,)` or `(A, B)`.
    Tuple(List<TypeId>),
    /// `[T; N]`.
    Array {
        /// The element type.
        elem: TypeId,
        /// The length, an expression.
        len: ExprId,
    },
    /// `[T]`.
    Slice(TypeId),
    /// `T in 0..=9` (S44): the integers of `T` from one end to the other,
    /// both included.
    Ranged {
        /// The integer type.
        base: TypeId,
        /// The first value, if written.
        start: Option<ExprId>,
        /// The last value, if written.
        end: Option<ExprId>,
    },
    /// `&T` or `&mut T`.
    Ref {
        /// `'a` in `&'a T`, if written.
        lifetime: Option<Lifetime>,
        /// True for `&mut`.
        mutable: bool,
        /// The referenced type.
        inner: TypeId,
    },
    /// `gc T`, `rc T` and their `weak`, `pinned` and `indirect` forms.
    Pointer {
        /// Which pointer.
        kind: PointerKind,
        /// The pointed-to type.
        inner: TypeId,
    },
    /// `dyn Trait`: a trait used as a type.
    Dyn {
        /// The trait, a `Path` type, or `Bounds` for `dyn A + B`.
        traits: TypeId,
        /// The object's lifetime bound, `'a` in `dyn A + 'a` (S41).
        lifetime: Option<Lifetime>,
    },
    /// `A + B`: several bounds at once. Only where a bound goes: the type
    /// of a `const` or generic parameter, and after `dyn` (S4).
    Bounds(List<TypeId>),
    /// `?Sized`: a bound that lifts the implicit `Sized` (Q41.3). Only
    /// where a bound goes.
    Maybe(TypeId),
    /// `record { .. }`, `object { .. }` or `dynamic { .. }`, with an
    /// optional header of the markers it gives up: `record: !Plain { .. }`
    /// (Q34.4).
    Shape {
        /// Which kind of shape.
        kind: ShapeKind,
        /// The markers after `: !`, each a path type: `Plain` in
        /// `record: !Plain {}`.
        gives_up: List<TypeId>,
        /// The fields, in source order.
        fields: List<ShapeField>,
        /// True if the list ends with `..` (only `dynamic`).
        open: bool,
        /// True if the list ends with `_`: other components must allow for
        /// fields added later (Q30.8).
        non_exhaustive: bool,
    },
    /// `enum { A, B: T }` (S5), or `enum { A, B, _ }`, with an optional
    /// header of the markers it gives up: `enum: !Send { .. }` (Q34.4).
    Enum {
        /// The markers after `: !`, each a path type.
        gives_up: List<TypeId>,
        /// The variants, in source order.
        variants: List<Variant>,
        /// True if the list ends with `_`: other components must allow for
        /// variants added later (Q30.8).
        non_exhaustive: bool,
    },
    /// `trait { .. }` (S7): routine signatures, each with an optional
    /// default body, after the traits it requires: `trait: Eq + Hash { .. }`
    /// (S30).
    Trait {
        /// The required traits, the supertraits.
        supertraits: List<TypeId>,
        /// The members.
        items: List<ItemId>,
    },
    /// `world { .. }` (S29): what a component may import and must export.
    World(List<WorldEntry>),
    /// `fn(A, B) -> R` or `proc(A) -> R`.
    Routine {
        /// `fn` or `proc`.
        kind: RoutineKind,
        /// The parameter types.
        params: List<TypeId>,
        /// `-> R`, if written.
        ret: Option<TypeId>,
    },
}

/// A prefix pointer type.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum PointerKind {
    /// `gc T`.
    Gc,
    /// `rc T`.
    Rc,
    /// `weak gc T`.
    WeakGc,
    /// `weak rc T`.
    WeakRc,
    /// `pinned gc T`.
    PinnedGc,
    /// `indirect gc T`.
    IndirectGc,
    /// `frozen gc T`: a `gc` object that never changes, which tasks may
    /// share (Q34).
    FrozenGc,
    /// `gc ref T`: a `T` inside a `gc` object, as the object and an
    /// offset (Q34.5).
    GcRef,
    /// `frozen gc ref T`: a `T` inside a `frozen gc` object (Q34.5).
    FrozenGcRef,
}

impl PointerKind {
    /// `gc ref` or `frozen gc ref`.
    pub fn gc_ref(frozen: bool) -> Self {
        if frozen {
            Self::FrozenGcRef
        } else {
            Self::GcRef
        }
    }

    /// True for `frozen gc` and `frozen gc ref`, whose object never
    /// changes.
    pub fn is_frozen(self) -> bool {
        match self {
            Self::FrozenGc | Self::FrozenGcRef => true,
            Self::Gc
            | Self::Rc
            | Self::WeakGc
            | Self::WeakRc
            | Self::PinnedGc
            | Self::IndirectGc
            | Self::GcRef => false,
        }
    }

    /// True for `gc ref` and `frozen gc ref`, two words: an object and an
    /// offset into it.
    pub fn is_gc_ref(self) -> bool {
        match self {
            Self::GcRef | Self::FrozenGcRef => true,
            Self::Gc
            | Self::Rc
            | Self::WeakGc
            | Self::WeakRc
            | Self::PinnedGc
            | Self::IndirectGc
            | Self::FrozenGc => false,
        }
    }
}

/// The three shape types.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ShapeKind {
    /// `record { .. }`: fixed fields, fixed layout.
    Record,
    /// `object { .. }`: declared fields plus properties added at runtime.
    Object,
    /// `dynamic { .. }`: a structural view of another value.
    Dynamic,
}

/// One field of a shape type: `name: T`, or `name?: T` in `dynamic`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ShapeField {
    /// The field name.
    pub name: Ident,
    /// `pub` before the name: visible outside the declaring module. Fields
    /// are private by default; `dynamic` fields take no `pub`.
    pub visibility: Visibility,
    /// True for `name?: T`: the field may be missing at runtime.
    pub optional: bool,
    /// The field type.
    pub ty: TypeId,
    /// The whole field.
    pub span: Span,
}

/// `fn` or `proc` in a routine type.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum RoutineKind {
    /// `fn(..)`: pure.
    Fn,
    /// `proc(..)`: general.
    Proc,
    /// `unsafe proc(..)`: its caller has to guarantee something the
    /// compiler can't check, so it is called in `unsafe { .. }` (S25). A
    /// `fn` is never unsafe.
    UnsafeProc,
}

/// One argument of a type-building call such as `List(i32)` or `Buf(16)`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConstArg {
    /// An argument read as a type.
    Type(TypeId),
    /// An argument that can only be a value: a literal, a negated literal,
    /// or a block.
    Expr(ExprId),
    /// A lifetime, `'a` in `Parser('a, i32)` (Q33).
    Lifetime(Lifetime),
}

/// `Item = T` in a bound such as `Iterator[Item = T]`: the trait's
/// associated `const` `Item` is `T` (S34).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AssocConstraint {
    /// The associated `const`.
    pub name: Ident,
    /// Its value.
    pub ty: TypeId,
    /// From the name to the end of the type.
    pub span: Span,
}
