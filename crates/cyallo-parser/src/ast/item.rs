//! Item nodes (step 3): `const`, `fn` and `proc`, `impl`, `mod`, `use`,
//! with attributes and `pub`; the whole file; generic parameters (S4) and
//! the entries of a `world { .. }` (S29).

use crate::ast::Lifetime;
use cyallo_lexer::Span;

use super::{ExprId, Ident, ItemId, List, PatId, Path, RoutineKind, TypeId};

/// A whole source file: its items, in order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct File {
    /// `#![..]` attributes at the start of the file. They apply to the
    /// whole file. None is defined yet: a world is declared in the
    /// component's `cyallo.toml` (Q31).
    pub attrs: List<Attribute>,
    /// The top-level items.
    pub items: List<ItemId>,
    /// The whole input.
    pub span: Span,
}

/// An item and its source range.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Item {
    /// What the item is.
    pub kind: ItemKind,
    /// `#[..]` attributes before it (S19).
    pub attrs: List<Attribute>,
    /// `pub` or not (S18).
    pub visibility: Visibility,
    /// From the first attribute, or `pub`, to the end of the item.
    pub span: Span,
}

/// The kinds of item.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ItemKind {
    /// An item that could not be parsed. A diagnostic explains it.
    Error,
    /// `const Name: T = value;`. Every named type is one (S3). In a trait
    /// or a world, `const Name: T;` declares an associated `const` without
    /// a value, which each `impl` gives.
    Const {
        /// The name.
        name: Ident,
        /// `: T`, if written.
        ty: Option<TypeId>,
        /// The value; for a type, a type expression such as
        /// `record { .. }`. `None` only for a declaration without a value.
        value: Option<ExprId>,
    },
    /// A `fn` or `proc`.
    Routine(Routine),
    /// `impl Type { .. }` or `impl Trait for Type { .. }` (S7), with
    /// optional generic parameters: `impl[T: Display] Display for List(T)`.
    Impl {
        /// `[T: Bound, ..]` after `impl`.
        generics: List<GenericParam>,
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
    /// `use tree;` (S17).
    Use(UseTree),
}

/// A `fn` or `proc` declaration.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Routine {
    /// `fn` (pure) or `proc` (general).
    pub kind: RoutineKind,
    /// The name.
    pub name: Ident,
    /// `[T: Bound, ..]` after the name: inferred `const` parameters (S4).
    pub generics: List<GenericParam>,
    /// The parameters.
    pub params: List<Param>,
    /// `-> T`, if written.
    pub ret: Option<TypeId>,
    /// The body block. `None` only for a trait member without a default.
    pub body: Option<ExprId>,
}

/// One parameter in brackets (S4): an inferred `const` parameter, `T` or
/// `T: Bound` (`[T: Ord]` is shorthand for an inferred `const T: Ord`), or
/// a lifetime, `'a` (Q33).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GenericParam {
    /// What it is.
    pub kind: GenericParamKind,
    /// The whole parameter.
    pub span: Span,
}

/// What a generic parameter is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GenericParamKind {
    /// `T` or `T: Bound`: an inferred `const` parameter.
    Type {
        /// The name.
        name: Ident,
        /// The bound, written as the parameter's type: `Ord`, `Eq + Hash`,
        /// or `type`. `None` for a bare `T`, which means `T: type`.
        bound: Option<TypeId>,
    },
    /// `'a`, or `'b: 'a + 'c` with the lifetimes it outlives (Q33).
    Lifetime {
        /// The lifetime.
        lifetime: Lifetime,
        /// The lifetimes it outlives.
        outlives: List<Lifetime>,
    },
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
    /// `const name: T`: known during checking, as in `const T: type`.
    Const {
        /// The name.
        name: Ident,
        /// The type, often `type`.
        ty: TypeId,
    },
    /// `self`, `&self` or `&mut self` (S8).
    SelfShort(SelfMode),
    /// `self: T`, for other receivers such as `self: gc Self` (S8).
    SelfTyped(TypeId),
    /// `'a` in a type-building `fn`'s parameters (Q33).
    Lifetime(Lifetime),
}

/// The shorthand `self` receivers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SelfMode {
    /// `self`.
    Value,
    /// `&self`.
    Ref,
    /// `&mut self`.
    RefMut,
}

/// `#[path(args)]` or `#[path = value]`, stored without interpretation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Attribute {
    /// The name, such as `test`, `native` or `lang`.
    pub path: Path,
    /// The tokens inside the parentheses, if any: from after `(` to
    /// before `)`.
    pub args: Option<Span>,
    /// The literal after `=`, as in `#[lang = "Range"]`.
    pub value: Option<Span>,
    /// From `#` to `]`.
    pub span: Span,
}

/// Whether an item is visible outside its module (S18).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Visibility {
    /// No marker: visible in the whole component. For a field, the
    /// record's own visibility.
    Component,
    /// `pub`: visible to other components too.
    Pub,
    /// `priv`: visible in its module and the modules inside it.
    Priv,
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
    /// A tree that could not be parsed. A diagnostic explains it.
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

/// One entry of a `world { .. }` (S29). `import`, `export` and `include`
/// are contextual words, meaningful only there.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WorldEntry {
    /// What the entry is.
    pub kind: WorldEntryKind,
    /// From the word to the `;` or the closing `}`.
    pub span: Span,
}

/// The kinds of world entry.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WorldEntryKind {
    /// An entry that could not be parsed. A diagnostic explains it.
    Error,
    /// `import path;`, `import path as name;`, or `import path { members }`
    /// naming the members the component may use.
    Import {
        /// What is imported.
        path: Path,
        /// `as name`, if written.
        alias: Option<Ident>,
        /// The member signatures in braces, if written.
        members: Option<List<ItemId>>,
    },
    /// `export item`: a routine signature or a `const` the component must
    /// provide.
    Export(ItemId),
    /// `include path;`: every entry of another world.
    Include(Path),
}

/// One variant of an `enum { .. }` type: `Name` or `Name: Type` (S5).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Variant {
    /// The variant name.
    pub name: Ident,
    /// The payload type, exactly one type of any kind.
    pub payload: Option<TypeId>,
    /// The whole variant.
    pub span: Span,
}
