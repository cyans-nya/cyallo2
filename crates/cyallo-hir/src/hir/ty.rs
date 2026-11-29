//! Type nodes. Types are never generated, so they carry no desugaring
//! marker.

use cyallo_lexer::Span;

use super::{
    ExprId, Ident, ItemId, List, Path, PointerKind, RoutineKind, ShapeKind, TypeId, Variant,
    WorldEntry,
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
    /// `&T` or `&mut T`.
    Ref {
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
    /// `dyn Trait`, or `dyn A + B` with a `Bounds` inside.
    Dyn(TypeId),
    /// `A + B`: several bounds, where a bound goes.
    Bounds(List<TypeId>),
    /// `world { .. }`.
    World(List<WorldEntry>),
    /// `record { .. }`, `object { .. }` or `dynamic { .. }`.
    Shape {
        /// Which kind of shape.
        kind: ShapeKind,
        /// The fields, in source order.
        fields: List<ShapeField>,
        /// True if the list ends with `..` (only `dynamic`).
        open: bool,
    },
    /// `enum { A, B: T }`.
    Enum(List<Variant>),
    /// `trait { .. }`: routine signatures, each with an optional default
    /// body.
    Trait(List<ItemId>),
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
}
