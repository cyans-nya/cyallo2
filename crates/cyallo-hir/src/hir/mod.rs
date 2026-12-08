//! The HIR tree: nodes in arenas, linked by typed indices, as in the AST.
//!
//! The shape follows the AST one to one, except for the desugared
//! constructs: HIR has no `for`, `while`, range or `?` expression. Their
//! replacements are built from ordinary nodes plus three things user code
//! cannot write: a [`PathRef::Lang`] naming a [`LangItem`], a
//! [`FieldName::Lang`] naming a [`LangField`](crate::lang::LangField), and a [`GenLocal`], the
//! hygienic binding `<_n>`.
//!
//! Every expression, pattern, statement, match arm and literal field keeps
//! a span and a `desugaring` marker, which is `None` for nodes the user
//! wrote and names the desugaring for generated ones.
//!
//! Leaf types that hold no node ids (operators, identifiers, labels,
//! literal kinds, path segments) are the parser's own, re-exported here.
//!
//! Accessors never panic. An id or list from another `Hir` gives a shared
//! `Error` node or an empty slice instead.

mod expr;
mod item;
mod pat;
mod stmt;
mod ty;

use std::fmt;
use std::marker::PhantomData;

use cyallo_lexer::Span;

pub use cyallo_parser::ast::{
    AllocKind, AssignOp, BinaryOp, BindingMode, Capture, CaptureMode, CaptureTarget, CastKind,
    ClosureKind, Ident, Label, Lifetime, LitKind, PathSegment, PointerKind, RangeKind, RoutineKind,
    Safety, SegmentName, SelfMode, ShapeKind, UnaryOp, Visibility,
};
pub use expr::{
    BinaryTerm, Closure, ClosureParam, Expr, ExprKind, FieldInit, FieldName, IfArm, LiteralRest,
    MatchArm,
};
pub use item::{
    Attribute, File, GenericParam, GenericParamKind, Item, ItemKind, Param, ParamKind, Routine,
    UseTree, UseTreeKind, Variant, WorldEntry, WorldEntryKind,
};
pub use pat::{BindingName, FieldPat, Pat, PatKind};
pub use stmt::{Stmt, StmtKind};
pub use ty::{AssocConstraint, ConstArg, ShapeField, Type, TypeKind};

use crate::lang::LangItem;

/// Converts an arena length to a `u32` index.
///
/// HIR nodes are bounded by a small multiple of the AST's, which are
/// bounded by the tokens, so this only saturates on inputs far larger than
/// memory allows. It saturates instead of panicking, as the AST does.
fn to_index(len: usize) -> u32 {
    u32::try_from(len).unwrap_or(u32::MAX)
}

/// Declares a typed index into one of the [`Hir`] arenas.
macro_rules! node_id {
    ($(#[$doc:meta])* $name:ident, $what:literal) => {
        $(#[$doc])*
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
        pub struct $name(u32);

        impl $name {
            #[doc = concat!("The position in the ", $what, " arena.")]
            pub fn index(self) -> u32 {
                self.0
            }
        }
    };
}

node_id!(
    /// Index of an expression in a [`Hir`].
    ExprId,
    "expression"
);
node_id!(
    /// Index of a type in a [`Hir`].
    TypeId,
    "type"
);
node_id!(
    /// Index of a pattern in a [`Hir`].
    PatId,
    "pattern"
);
node_id!(
    /// Index of a statement in a [`Hir`].
    StmtId,
    "statement"
);
node_id!(
    /// Index of an item in a [`Hir`].
    ItemId,
    "item"
);

/// A compiler-generated binding, written `<_n>`.
///
/// It is hygienic: it is not an interned symbol, so no identifier in user
/// code can name it or collide with it. Numbers are unique within one
/// lowered file and start at 1.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct GenLocal(u32);

impl GenLocal {
    /// The first number given out.
    pub const FIRST: Self = Self(1);

    /// The number `n` of `<_n>`.
    pub fn number(self) -> u32 {
        self.0
    }

    /// The next binding after this one.
    ///
    /// Each `for` loop takes two, and a `for` needs at least eight bytes of
    /// source, so numbers stay far below `u32::MAX`. Saturating keeps this
    /// from panicking if that ever breaks.
    pub(crate) fn next(self) -> Self {
        Self(self.0.saturating_add(1))
    }
}

/// A sequence of `T` stored in the [`Hir`]: a start and a length in the
/// pool for `T`. Read it with [`Hir::list`].
pub struct List<T> {
    start: u32,
    len: u32,
    marker: PhantomData<fn() -> T>,
}

impl<T> List<T> {
    /// The empty list.
    pub const EMPTY: Self = Self {
        start: 0,
        len: 0,
        marker: PhantomData,
    };

    /// Number of items.
    pub fn len(self) -> usize {
        self.len as usize
    }

    /// True if the list has no items.
    pub fn is_empty(self) -> bool {
        self.len == 0
    }
}

// Written by hand: a derive would require `T: Clone` and so on, but a list
// is only two numbers whatever `T` is.
impl<T> Clone for List<T> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<T> Copy for List<T> {}

impl<T> PartialEq for List<T> {
    fn eq(&self, other: &Self) -> bool {
        self.start == other.start && self.len == other.len
    }
}

impl<T> Eq for List<T> {}

impl<T> fmt::Debug for List<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "List({}+{})", self.start, self.len)
    }
}

/// A path as written, `a` or `a::b::c`. Never resolved in HIR.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Path {
    /// The segments, in order.
    pub segments: List<PathSegment>,
    /// From the first segment to the last.
    pub span: Span,
}

/// What a path expression or pattern names: a path the user wrote, or a
/// lang item that generated code refers to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PathRef {
    /// A path from the source.
    Written(Path),
    /// A lang item, `<lang Range>`. Never looked up by name.
    Lang(LangItem),
}

/// Item kinds that the HIR stores in lists. Implemented for every type
/// that can appear in a [`List`].
pub trait ListItem: Sized {
    /// Every item of this kind in `hir`, in the order they were added.
    fn pool(hir: &Hir) -> &[Self];
}

/// The mutable side of [`ListItem`], for lowering only.
pub(crate) trait ListStore: ListItem {
    /// The stack for lists of `Self` being built.
    fn scratch(hir: &Hir) -> &Vec<Self>;
    /// The same, to push on.
    fn scratch_mut(hir: &mut Hir) -> &mut Vec<Self>;
    /// The pool and the stack together, to move finished items across.
    fn pool_and_scratch(hir: &mut Hir) -> (&mut Vec<Self>, &mut Vec<Self>);
}

/// No span, for the shared foreign nodes.
const NO_SPAN: Span = Span { start: 0, end: 0 };

/// A shared node for ids that do not belong to the `Hir` they are read from.
static FOREIGN_EXPR: Expr = Expr {
    kind: ExprKind::Error,
    span: NO_SPAN,
    desugaring: None,
};

/// See [`FOREIGN_EXPR`].
static FOREIGN_TYPE: Type = Type {
    kind: TypeKind::Error,
    span: NO_SPAN,
};

/// See [`FOREIGN_EXPR`].
static FOREIGN_PAT: Pat = Pat {
    kind: PatKind::Error,
    span: NO_SPAN,
    desugaring: None,
};

/// See [`FOREIGN_EXPR`].
static FOREIGN_STMT: Stmt = Stmt {
    kind: StmtKind::Error,
    span: NO_SPAN,
    desugaring: None,
};

/// See [`FOREIGN_EXPR`].
static FOREIGN_ITEM: Item = Item {
    kind: ItemKind::Error,
    attrs: List::EMPTY,
    visibility: Visibility::Component,
    span: NO_SPAN,
};

/// All nodes of one lowered file.
#[derive(Clone, Debug, Default)]
pub struct Hir {
    exprs: Vec<Expr>,
    types: Vec<Type>,
    pats: Vec<Pat>,
    stmts: Vec<Stmt>,
    items: Vec<Item>,
    expr_ids: Vec<ExprId>,
    type_ids: Vec<TypeId>,
    pat_ids: Vec<PatId>,
    stmt_ids: Vec<StmtId>,
    item_ids: Vec<ItemId>,
    segments: Vec<PathSegment>,
    field_inits: Vec<FieldInit>,
    field_pats: Vec<FieldPat>,
    arms: Vec<MatchArm>,
    binary_terms: Vec<BinaryTerm>,
    if_arms: Vec<IfArm>,
    captures: Vec<Capture>,
    closure_params: Vec<ClosureParam>,
    item_params: Vec<Param>,
    attributes: Vec<Attribute>,
    use_trees: Vec<UseTree>,
    variants: Vec<Variant>,
    shape_fields: Vec<ShapeField>,
    const_args: Vec<ConstArg>,
    assoc_constraints: Vec<AssocConstraint>,
    generic_params: Vec<GenericParam>,
    lifetimes: Vec<Lifetime>,
    world_entries: Vec<WorldEntry>,
    /// The value each `|>` binding holds: its binding and the expression
    /// piped in, in the order of the bindings' numbers.
    piped: Vec<(GenLocal, ExprId)>,
    /// The lists being built, while lowering. See [`Hir::list_mark`].
    scratch: Scratch,
}

/// One stack per list type, for the lists being built. A list's items are
/// pushed on its type's stack and moved into the pool when the list is
/// finished. A nested list is always finished before the list around it
/// gets its next item, so one stack per type is enough, and it is reused
/// for the whole file instead of a new `Vec` per list.
#[derive(Clone, Debug, Default)]
struct Scratch {
    expr_ids: Vec<ExprId>,
    type_ids: Vec<TypeId>,
    pat_ids: Vec<PatId>,
    stmt_ids: Vec<StmtId>,
    item_ids: Vec<ItemId>,
    segments: Vec<PathSegment>,
    field_inits: Vec<FieldInit>,
    field_pats: Vec<FieldPat>,
    arms: Vec<MatchArm>,
    binary_terms: Vec<BinaryTerm>,
    if_arms: Vec<IfArm>,
    captures: Vec<Capture>,
    closure_params: Vec<ClosureParam>,
    item_params: Vec<Param>,
    attributes: Vec<Attribute>,
    use_trees: Vec<UseTree>,
    variants: Vec<Variant>,
    shape_fields: Vec<ShapeField>,
    const_args: Vec<ConstArg>,
    assoc_constraints: Vec<AssocConstraint>,
    generic_params: Vec<GenericParam>,
    lifetimes: Vec<Lifetime>,
    world_entries: Vec<WorldEntry>,
}

/// Where a list being built starts on its type's scratch stack.
#[must_use = "a list that is started must be finished"]
pub(crate) struct ListMark<T> {
    top: usize,
    marker: PhantomData<fn() -> T>,
}

impl Hir {
    /// The expression `id`.
    pub fn expr(&self, id: ExprId) -> &Expr {
        self.exprs.get(id.0 as usize).unwrap_or(&FOREIGN_EXPR)
    }

    /// The type `id`.
    pub fn ty(&self, id: TypeId) -> &Type {
        self.types.get(id.0 as usize).unwrap_or(&FOREIGN_TYPE)
    }

    /// The pattern `id`.
    pub fn pat(&self, id: PatId) -> &Pat {
        self.pats.get(id.0 as usize).unwrap_or(&FOREIGN_PAT)
    }

    /// The statement `id`.
    pub fn stmt(&self, id: StmtId) -> &Stmt {
        self.stmts.get(id.0 as usize).unwrap_or(&FOREIGN_STMT)
    }

    /// The item `id`.
    pub fn item(&self, id: ItemId) -> &Item {
        self.items.get(id.0 as usize).unwrap_or(&FOREIGN_ITEM)
    }

    /// The items of `list`.
    pub fn list<T: ListItem>(&self, list: List<T>) -> &[T] {
        let start = list.start as usize;
        T::pool(self)
            .get(start..start + list.len())
            .unwrap_or_default()
    }

    /// Every item, nested ones included, in the order they were added.
    pub fn items(&self) -> &[Item] {
        &self.items
    }

    /// Every expression, in the order they were added.
    pub fn exprs(&self) -> &[Expr] {
        &self.exprs
    }

    /// Every pattern, in the order they were added.
    pub fn pats(&self) -> &[Pat] {
        &self.pats
    }

    /// Every statement, in the order they were added.
    pub fn stmts(&self) -> &[Stmt] {
        &self.stmts
    }

    /// The expression piped into the `|>` binding `local`, which a `$`
    /// reads; `None` if `local` isn't one. Checking evaluates a `$` given
    /// to a `const` parameter as this expression.
    pub fn piped_value(&self, local: GenLocal) -> Option<ExprId> {
        let i = self
            .piped
            .binary_search_by_key(&local.number(), |(l, _)| l.number())
            .ok()?;
        Some(self.piped[i].1)
    }

    /// Records that the `|>` binding `local` holds `value`. Bindings are
    /// recorded in the order they are numbered.
    pub(crate) fn record_piped(&mut self, local: GenLocal, value: ExprId) {
        debug_assert!(
            self.piped
                .last()
                .is_none_or(|(l, _)| l.number() < local.number())
        );
        self.piped.push((local, value));
    }

    /// Every type, in the order they were added.
    pub fn types(&self) -> &[Type] {
        &self.types
    }

    /// The id of every type, in the order they were added.
    pub fn type_ids(&self) -> impl DoubleEndedIterator<Item = TypeId> + ExactSizeIterator + use<> {
        (0..to_index(self.types.len())).map(TypeId)
    }

    /// The id of every item, nested ones included, in the order they were
    /// added.
    pub fn item_ids(&self) -> impl DoubleEndedIterator<Item = ItemId> + ExactSizeIterator + use<> {
        (0..to_index(self.items.len())).map(ItemId)
    }

    /// Every match arm, in the order they were added.
    pub fn arms(&self) -> &[MatchArm] {
        &self.arms
    }

    /// Every literal field, in the order they were added.
    pub fn field_inits(&self) -> &[FieldInit] {
        &self.field_inits
    }

    /// Adds an expression.
    pub(crate) fn alloc_expr(&mut self, expr: Expr) -> ExprId {
        let id = ExprId(to_index(self.exprs.len()));
        self.exprs.push(expr);
        id
    }

    /// Adds a type.
    pub(crate) fn alloc_type(&mut self, ty: Type) -> TypeId {
        let id = TypeId(to_index(self.types.len()));
        self.types.push(ty);
        id
    }

    /// Adds a pattern.
    pub(crate) fn alloc_pat(&mut self, pat: Pat) -> PatId {
        let id = PatId(to_index(self.pats.len()));
        self.pats.push(pat);
        id
    }

    /// Adds a statement.
    pub(crate) fn alloc_stmt(&mut self, stmt: Stmt) -> StmtId {
        let id = StmtId(to_index(self.stmts.len()));
        self.stmts.push(stmt);
        id
    }

    /// Adds an item.
    pub(crate) fn alloc_item(&mut self, item: Item) -> ItemId {
        let id = ItemId(to_index(self.items.len()));
        self.items.push(item);
        id
    }

    /// Starts a list of `T`: its items are the ones pushed with
    /// [`Self::list_push`] until [`Self::list_finish`].
    pub(crate) fn list_mark<T: ListStore>(&self) -> ListMark<T> {
        ListMark {
            top: T::scratch(self).len(),
            marker: PhantomData,
        }
    }

    /// Adds an item to the innermost list of `T` being built.
    pub(crate) fn list_push<T: ListStore>(&mut self, item: T) {
        T::scratch_mut(self).push(item);
    }

    /// Finishes the list started at `mark`: moves its items into the pool
    /// for `T`, contiguously.
    pub(crate) fn list_finish<T: ListStore>(&mut self, mark: ListMark<T>) -> List<T> {
        let (pool, scratch) = T::pool_and_scratch(self);
        let len = scratch.len() - mark.top;
        if len == 0 {
            return List::EMPTY;
        }
        let start = to_index(pool.len());
        pool.extend(scratch.drain(mark.top..));
        List {
            start,
            len: to_index(len),
            marker: PhantomData,
        }
    }

    /// A list of items that are already built, such as the fixed arms a
    /// desugaring makes. They go straight into the pool, which is safe even
    /// while a list of `T` is being built: its items are on the scratch
    /// stack, not in the pool, until it is finished.
    pub(crate) fn list_of<T: ListStore>(&mut self, items: impl IntoIterator<Item = T>) -> List<T> {
        let (pool, _) = T::pool_and_scratch(self);
        let start = pool.len();
        pool.extend(items);
        let len = pool.len() - start;
        if len == 0 {
            return List::EMPTY;
        }
        List {
            start: to_index(start),
            len: to_index(len),
            marker: PhantomData,
        }
    }
}

/// Implements [`ListItem`] and [`ListStore`] for a type and its pool field.
macro_rules! list_item {
    ($item:ty, $field:ident) => {
        impl ListItem for $item {
            fn pool(hir: &Hir) -> &[Self] {
                &hir.$field
            }
        }

        impl ListStore for $item {
            fn scratch(hir: &Hir) -> &Vec<Self> {
                &hir.scratch.$field
            }

            fn scratch_mut(hir: &mut Hir) -> &mut Vec<Self> {
                &mut hir.scratch.$field
            }

            fn pool_and_scratch(hir: &mut Hir) -> (&mut Vec<Self>, &mut Vec<Self>) {
                (&mut hir.$field, &mut hir.scratch.$field)
            }
        }
    };
}

list_item!(ExprId, expr_ids);
list_item!(TypeId, type_ids);
list_item!(PatId, pat_ids);
list_item!(StmtId, stmt_ids);
list_item!(ItemId, item_ids);
list_item!(PathSegment, segments);
list_item!(FieldInit, field_inits);
list_item!(FieldPat, field_pats);
list_item!(MatchArm, arms);
list_item!(BinaryTerm, binary_terms);
list_item!(IfArm, if_arms);
list_item!(Capture, captures);
list_item!(ClosureParam, closure_params);
list_item!(Param, item_params);
list_item!(Attribute, attributes);
list_item!(UseTree, use_trees);
list_item!(Variant, variants);
list_item!(ShapeField, shape_fields);
list_item!(ConstArg, const_args);
list_item!(AssocConstraint, assoc_constraints);
list_item!(GenericParam, generic_params);
list_item!(Lifetime, lifetimes);
list_item!(WorldEntry, world_entries);
