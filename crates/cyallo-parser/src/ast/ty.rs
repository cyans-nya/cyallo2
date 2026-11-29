//! Type nodes.

use cyallo_lexer::Span;

use super::{ExprId, Ident, ItemId, List, Path, TypeId, Variant, WorldEntry};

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
    /// `dyn Trait`: a trait used as a type. The trait is a `Path` type, or
    /// `Bounds` for `dyn A + B`.
    Dyn(TypeId),
    /// `A + B`: several bounds at once. Only where a bound goes: the type
    /// of a `const` or generic parameter, and after `dyn` (S4).
    Bounds(List<TypeId>),
    /// `record { .. }`, `object { .. }` or `dynamic { .. }`.
    Shape {
        /// Which kind of shape.
        kind: ShapeKind,
        /// The fields, in source order.
        fields: List<ShapeField>,
        /// True if the list ends with `..` (only `dynamic`).
        open: bool,
    },
    /// `enum { A, B: T }` (S5).
    Enum(List<Variant>),
    /// `trait { .. }` (S7): routine signatures, each with an optional
    /// default body.
    Trait(List<ItemId>),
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
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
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
}

/// The three shape types.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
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
    /// True for `name?: T`: the field may be missing at runtime.
    pub optional: bool,
    /// The field type.
    pub ty: TypeId,
    /// The whole field.
    pub span: Span,
}

/// `fn` or `proc` in a routine type.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RoutineKind {
    /// `fn(..)`: pure.
    Fn,
    /// `proc(..)`: general.
    Proc,
}

/// One argument of a type-building call such as `List(i32)` or `Buf(16)`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConstArg {
    /// An argument read as a type.
    Type(TypeId),
    /// An argument that can only be a value: a literal, a negated literal,
    /// or a block.
    Expr(ExprId),
}
