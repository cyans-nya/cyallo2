//! Type nodes. Types are never generated, so they carry no desugaring
//! marker.

use super::Lifetime;
use cyallo_lexer::Span;

use super::{
    ExprId, Ident, ItemId, List, Path, PointerKind, RoutineKind, ShapeKind, TypeId, Variant,
    Visibility, WorldEntry,
};

/// A type and its source range.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Type {
    /// What the type is.
    pub kind: TypeKind,
    /// From its first token to its last.
    pub span: Span,
}

/// The kinds of type, the same as the AST's.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TypeKind {
    /// A type that could not be parsed. The parser reported it.
    Error,
    /// `a::B`, or a call of a type-building routine, `List(i32)`.
    Path {
        /// The named type or routine.
        path: Path,
        /// The `const` arguments in parentheses, if written.
        args: Option<List<ConstArg>>,
        /// `[Item = T, ..]`: constraints on associated `const` items (S34).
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
    /// `A + B`: several bounds, where a bound goes.
    Bounds(List<TypeId>),
    /// `?Sized`, where a bound goes: lifts the implicit `Sized` (Q41.3).
    Maybe(TypeId),
    /// `world { .. }`.
    World(List<WorldEntry>),
    /// `record { .. }`, `object { .. }` or `dynamic { .. }`, with the
    /// markers it gives up: `record: !Plain { .. }` (Q34.4).
    Shape {
        /// Which kind of shape.
        kind: ShapeKind,
        /// The markers after `: !`, each a path type.
        gives_up: List<TypeId>,
        /// The fields, in source order.
        fields: List<ShapeField>,
        /// True if the list ends with `..` (only `dynamic`).
        open: bool,
        /// True if the list ends with `_`: other components must allow for
        /// fields added later (Q30.8).
        non_exhaustive: bool,
    },
    /// `enum { A, B: T }`, or `enum { A, B, _ }`, with the markers it
    /// gives up: `enum: !Send { .. }` (Q34.4).
    Enum {
        /// The markers after `: !`, each a path type.
        gives_up: List<TypeId>,
        /// The variants, in source order.
        variants: List<Variant>,
        /// True if the list ends with `_` (Q30.8).
        non_exhaustive: bool,
    },
    /// `trait: Eq { .. }`: the required traits, then routine signatures,
    /// each with an optional default body.
    Trait {
        /// The required traits, the supertraits (S30).
        supertraits: List<TypeId>,
        /// The members.
        items: List<ItemId>,
    },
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

/// One field of a shape type: `name: T`, or `name?: T` in `dynamic`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ShapeField {
    /// The field name.
    pub name: Ident,
    /// `pub`, or private by default.
    pub visibility: Visibility,
    /// True for `name?: T`.
    pub optional: bool,
    /// The field type.
    pub ty: TypeId,
    /// The whole field.
    pub span: Span,
}

/// One argument of a type-building call such as `List(i32)` or `Buf(16)`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConstArg {
    /// An argument read as a type.
    Type(TypeId),
    /// An argument that can only be a value.
    Expr(ExprId),
    /// A lifetime, `'a` in `Parser('a, i32)` (Q33).
    Lifetime(Lifetime),
}

/// `Item = T`: a trait's associated `const` `Item` is `T` (S34).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AssocConstraint {
    /// The associated `const`.
    pub name: Ident,
    /// Its value.
    pub ty: TypeId,
    /// From the name to the end of the type.
    pub span: Span,
}
