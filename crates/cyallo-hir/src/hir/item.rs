//! Item nodes and the whole file, carried over from the AST as they are.
//! Modules, `use`, `impl` and visibility mean nothing yet in HIR.

use cyallo_lexer::Span;

use super::{ExprId, Ident, ItemId, List, PatId, Path, RoutineKind, SelfMode, TypeId, Visibility};

/// A whole lowered file: its items, in order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct File {
    /// The top-level items.
    pub items: List<ItemId>,
    /// The whole input.
    pub span: Span,
}

/// An item and its source range. Items are never generated.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Item {
    /// What the item is.
    pub kind: ItemKind,
    /// `#[..]` attributes before it.
    pub attrs: List<Attribute>,
    /// `pub` or not.
    pub visibility: Visibility,
    /// From the first attribute, or `pub`, to the end of the item.
    pub span: Span,
}

/// The kinds of item, the same as the AST's.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ItemKind {
    /// An item that could not be parsed. The parser reported it.
    Error,
    /// `const Name: T = value;`.
    Const {
        /// The name.
        name: Ident,
        /// `: T`, if written.
        ty: Option<TypeId>,
        /// The value.
        value: ExprId,
    },
    /// A `fn` or `proc`.
    Routine(Routine),
    /// `impl Type { .. }` or `impl Trait for Type { .. }`.
    Impl {
        /// The trait, for `impl Trait for Type`.
        trait_ref: Option<TypeId>,
        /// The type the items belong to.
        self_ty: TypeId,
        /// The items in the braces.
        items: List<ItemId>,
    },
    /// `mod name;`, or `mod name { .. }` with the items inline.
    Mod {
        /// The module name.
        name: Ident,
        /// The inline items; `None` for `mod name;`.
        items: Option<List<ItemId>>,
    },
    /// `use tree;`.
    Use(UseTree),
}

/// A `fn` or `proc` declaration.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Routine {
    /// `fn` (pure) or `proc` (general).
    pub kind: RoutineKind,
    /// The name.
    pub name: Ident,
    /// The parameters.
    pub params: List<Param>,
    /// `-> T`, if written.
    pub ret: Option<TypeId>,
    /// The body block. `None` only for a trait member without a default.
    pub body: Option<ExprId>,
}

/// One routine parameter.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Param {
    /// What kind of parameter.
    pub kind: ParamKind,
    /// The whole parameter.
    pub span: Span,
}

/// The kinds of routine parameter.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ParamKind {
    /// `pat: T`.
    Value {
        /// The pattern.
        pat: PatId,
        /// The type.
        ty: TypeId,
    },
    /// `const name: T`.
    Const {
        /// The name.
        name: Ident,
        /// The type, often `type`.
        ty: TypeId,
    },
    /// `self`, `&self` or `&mut self`.
    SelfShort(SelfMode),
    /// `self: T`.
    SelfTyped(TypeId),
}

/// `#[path(args)]`, stored without interpretation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Attribute {
    /// The name, such as `test` or `native`.
    pub path: Path,
    /// The tokens inside the parentheses, if any.
    pub args: Option<Span>,
    /// From `#` to `]`.
    pub span: Span,
}

/// One tree of a `use`: `a::b`, `a::b as c`, `a::*`, `a::{b, c}`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct UseTree {
    /// What the tree imports.
    pub kind: UseTreeKind,
    /// The whole tree.
    pub span: Span,
}

/// The kinds of use tree.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UseTreeKind {
    /// A tree that could not be parsed. The parser reported it.
    Error,
    /// `a::b`, or `a::b as c`.
    Simple {
        /// The imported path.
        path: Path,
        /// `as c`, if written.
        rename: Option<Ident>,
    },
    /// `a::*`, or `*` inside a group.
    Glob {
        /// The path before `::*`, if any.
        prefix: Option<Path>,
    },
    /// `a::{b, c}`, or `{b, c}` inside a group.
    Group {
        /// The path before `::{`, if any.
        prefix: Option<Path>,
        /// The trees in the braces.
        trees: List<UseTree>,
    },
}

/// One variant of an `enum { .. }` type: `Name` or `Name: Type`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Variant {
    /// The variant name.
    pub name: Ident,
    /// The payload type.
    pub payload: Option<TypeId>,
    /// The whole variant.
    pub span: Span,
}
