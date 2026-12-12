//! The typed AST: nodes in arenas, linked by typed indices.
//!
//! Expressions, types, patterns, statements and items each live in their
//! own arena and are named by [`ExprId`], [`TypeId`], [`PatId`],
//! [`StmtId`] and [`ItemId`]. A node's children that come in a sequence
//! (call arguments, tuple elements, match arms) are a [`List`]: a range in
//! a per-kind pool, so a node never owns a `Vec`.
//!
//! Every node keeps its [`Span`]. Names are [`Symbol`]s from the lexer's
//! interner, and literal values are read from the source through the span,
//! so the AST holds no strings.
//!
//! Accessors never panic. An id or list from another `Ast` gives a shared
//! `Error` node or an empty slice instead.

mod expr;
mod height;
mod item;
mod pat;
mod stmt;
mod ty;

use std::fmt;
use std::marker::PhantomData;

use cyallo_lexer::{Span, Symbol};

pub use expr::{
    AllocKind, AssignOp, BinaryOp, BinaryTerm, Capture, CaptureMode, CaptureTarget, CastKind,
    Closure, ClosureKind, ClosureParam, Expr, ExprKind, FieldInit, IfArm, LiteralRest, MatchArm,
    PipeStage, Safety, UnaryOp,
};
pub use height::DEFAULT_MAX_HEIGHT;
use height::Heights;
pub use item::{
    Attribute, File, GenericParam, GenericParamKind, Item, ItemKind, Param, ParamKind, Routine,
    SelfMode, UseTree, UseTreeKind, Variant, Visibility, WorldEntry, WorldEntryKind,
};
pub use pat::{BindingMode, FieldPat, Pat, PatKind};
pub use stmt::{Stmt, StmtKind};
pub use ty::{
    AssocConstraint, ConstArg, PointerKind, RoutineKind, ShapeField, ShapeKind, Type, TypeKind,
};

use cyallo_lexer::error::to_offset as to_index;

/// Index of an expression in an [`Ast`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ExprId(u32);

/// Index of a type in an [`Ast`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct TypeId(u32);

/// Index of a pattern in an [`Ast`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct PatId(u32);

/// Index of a statement in an [`Ast`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct StmtId(u32);

/// Index of an item in an [`Ast`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ItemId(u32);

impl ExprId {
    /// The position in the expression arena.
    pub fn index(self) -> u32 {
        self.0
    }
}

impl TypeId {
    /// The position in the type arena.
    pub fn index(self) -> u32 {
        self.0
    }
}

impl PatId {
    /// The position in the pattern arena.
    pub fn index(self) -> u32 {
        self.0
    }
}

impl StmtId {
    /// The position in the statement arena.
    pub fn index(self) -> u32 {
        self.0
    }
}

impl ItemId {
    /// The position in the item arena.
    pub fn index(self) -> u32 {
        self.0
    }
}

/// A sequence of `T` stored in the [`Ast`]: a start and a length in the
/// pool for `T`. Read it with [`Ast::list`].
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

/// A name and where it was written.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Ident {
    /// The interned name.
    pub name: Symbol,
    /// The identifier token.
    pub span: Span,
}

/// A loop or block label, `'name`.
///
/// The lexer interns identifiers but not lifetimes, so a label is only its
/// span; its text is the source at that span, quote included.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Label {
    /// The lifetime token, quote included.
    pub span: Span,
}

/// A lifetime, `'a` or `'_` (Q33). Like a label, only its span: its text is
/// the source there, quote included.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Lifetime {
    /// The lifetime token, quote included.
    pub span: Span,
}

/// What a path segment names.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SegmentName {
    /// An identifier.
    Ident(Symbol),
    /// `crate`, only as the first segment.
    Crate,
    /// `super`, at the start, possibly repeated.
    Super,
    /// `self`, only as the first segment.
    SelfValue,
    /// `Self`, only as the first segment.
    SelfType,
}

/// One segment of a path such as `a::b::c`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PathSegment {
    /// What the segment names.
    pub name: SegmentName,
    /// The segment's token.
    pub span: Span,
}

/// A path, `a`, `a::b::c` or `crate::a`. Never empty after parsing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Path {
    /// The segments, in order.
    pub segments: List<PathSegment>,
    /// From the first segment to the last.
    pub span: Span,
}

/// The kind of a literal token. Its value is the source text at the span.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LitKind {
    /// An integer, with an optional suffix.
    Int,
    /// A float, with an optional suffix.
    Float,
    /// A text string.
    Str,
    /// A byte string.
    ByteStr,
    /// A character.
    Char,
    /// A byte.
    Byte,
    /// `true` or `false`.
    Bool(bool),
}

/// Whether a range includes its end.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RangeKind {
    /// `a..b`: the end is excluded.
    HalfOpen,
    /// `a..=b`: the end is included.
    Inclusive,
}

/// Item kinds that the AST stores in lists. Implemented for every type that
/// can appear in a [`List`].
pub trait ListItem: Sized {
    /// Every item of this kind in `ast`, in the order they were added.
    fn pool(ast: &Ast) -> &[Self];
}

/// The mutable side of [`ListItem`], for the parser only.
pub(crate) trait ListStore: ListItem {
    /// The stack for lists of `Self` being built.
    fn scratch(ast: &Ast) -> &Vec<Self>;
    /// The same, to push on.
    fn scratch_mut(ast: &mut Ast) -> &mut Vec<Self>;
    /// The pool and the stack together, to move finished items across.
    fn pool_and_scratch(ast: &mut Ast) -> (&mut Vec<Self>, &mut Vec<Self>);
}

/// A shared node for ids that do not belong to the `Ast` they are read from.
static FOREIGN_EXPR: Expr = Expr {
    kind: ExprKind::Error,
    span: Span { start: 0, end: 0 },
};

/// See [`FOREIGN_EXPR`].
static FOREIGN_TYPE: Type = Type {
    kind: TypeKind::Error,
    span: Span { start: 0, end: 0 },
};

/// See [`FOREIGN_EXPR`].
static FOREIGN_PAT: Pat = Pat {
    kind: PatKind::Error,
    span: Span { start: 0, end: 0 },
};

/// See [`FOREIGN_EXPR`].
static FOREIGN_STMT: Stmt = Stmt {
    kind: StmtKind::Error,
    span: Span { start: 0, end: 0 },
};

/// See [`FOREIGN_EXPR`].
static FOREIGN_ITEM: Item = Item {
    kind: ItemKind::Error,
    attrs: List::EMPTY,
    visibility: Visibility::Component,
    span: Span { start: 0, end: 0 },
};

/// All nodes of one parse.
#[derive(Clone, Debug, Default)]
pub struct Ast {
    exprs: Vec<Expr>,
    types: Vec<Type>,
    pats: Vec<Pat>,
    stmts: Vec<Stmt>,
    stmt_ids: Vec<StmtId>,
    items: Vec<Item>,
    item_ids: Vec<ItemId>,
    item_params: Vec<Param>,
    attributes: Vec<Attribute>,
    use_trees: Vec<UseTree>,
    variants: Vec<Variant>,
    expr_ids: Vec<ExprId>,
    type_ids: Vec<TypeId>,
    pat_ids: Vec<PatId>,
    segments: Vec<PathSegment>,
    field_inits: Vec<FieldInit>,
    field_pats: Vec<FieldPat>,
    shape_fields: Vec<ShapeField>,
    const_args: Vec<ConstArg>,
    assoc_constraints: Vec<AssocConstraint>,
    generic_params: Vec<GenericParam>,
    lifetimes: Vec<Lifetime>,
    world_entries: Vec<WorldEntry>,
    arms: Vec<MatchArm>,
    binary_terms: Vec<BinaryTerm>,
    pipe_stages: Vec<PipeStage>,
    if_arms: Vec<IfArm>,
    captures: Vec<Capture>,
    params: Vec<ClosureParam>,
    heights: Heights,
    /// The lists being built, while parsing. See [`Ast::list_mark`].
    scratch: Scratch,
}

/// One stack per list type, for the lists being built. A list's items are
/// pushed on its type's stack, and moved into the pool when the list is
/// finished. Lists nest, but a nested list is always finished before the
/// list around it gets its next item, so one stack per type is enough, and
/// it is reused for the whole file instead of a new `Vec` per list.
#[derive(Clone, Debug, Default)]
struct Scratch {
    expr_ids: Vec<ExprId>,
    type_ids: Vec<TypeId>,
    pat_ids: Vec<PatId>,
    stmt_ids: Vec<StmtId>,
    item_ids: Vec<ItemId>,
    item_params: Vec<Param>,
    attributes: Vec<Attribute>,
    use_trees: Vec<UseTree>,
    variants: Vec<Variant>,
    segments: Vec<PathSegment>,
    field_inits: Vec<FieldInit>,
    field_pats: Vec<FieldPat>,
    shape_fields: Vec<ShapeField>,
    const_args: Vec<ConstArg>,
    assoc_constraints: Vec<AssocConstraint>,
    generic_params: Vec<GenericParam>,
    lifetimes: Vec<Lifetime>,
    world_entries: Vec<WorldEntry>,
    arms: Vec<MatchArm>,
    binary_terms: Vec<BinaryTerm>,
    pipe_stages: Vec<PipeStage>,
    if_arms: Vec<IfArm>,
    captures: Vec<Capture>,
    params: Vec<ClosureParam>,
}

/// Where a list being built starts on its type's scratch stack.
#[must_use = "a list that is started must be finished or discarded"]
pub(crate) struct ListMark<T> {
    top: usize,
    marker: PhantomData<fn() -> T>,
}

impl Ast {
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

    /// True if `id` is a `let`, or a run of `&&` with one among its
    /// operands: a condition that binds names.
    pub fn holds_let(&self, id: ExprId) -> bool {
        match self.expr(id).kind {
            ExprKind::Let { .. } => true,
            ExprKind::Binary { first, rest } => {
                let terms = self.list(rest);
                // A run's operators share a level, so the first one tells.
                terms.first().is_some_and(|term| term.op == BinaryOp::And)
                    && (self.holds_let(first)
                        || terms.iter().any(|term| self.holds_let(term.operand)))
            }
            _ => false,
        }
    }

    /// The items of `list`.
    pub fn list<T: ListItem>(&self, list: List<T>) -> &[T] {
        let start = list.start as usize;
        T::pool(self)
            .get(start..start + list.len())
            .unwrap_or_default()
    }

    /// Number of expressions.
    pub fn expr_count(&self) -> usize {
        self.exprs.len()
    }

    /// Adds an expression.
    pub(crate) fn alloc_expr(&mut self, kind: ExprKind, span: Span) -> ExprId {
        let kind = if self.heights.add(span) {
            kind
        } else {
            ExprKind::Error
        };
        let id = ExprId(to_index(self.exprs.len()));
        self.exprs.push(Expr { kind, span });
        id
    }

    /// Adds a type.
    pub(crate) fn alloc_type(&mut self, kind: TypeKind, span: Span) -> TypeId {
        let kind = if self.heights.add(span) {
            kind
        } else {
            TypeKind::Error
        };
        let id = TypeId(to_index(self.types.len()));
        self.types.push(Type { kind, span });
        id
    }

    /// Adds a pattern.
    pub(crate) fn alloc_pat(&mut self, kind: PatKind, span: Span) -> PatId {
        let kind = if self.heights.add(span) {
            kind
        } else {
            PatKind::Error
        };
        let id = PatId(to_index(self.pats.len()));
        self.pats.push(Pat { kind, span });
        id
    }

    /// Adds a statement.
    pub(crate) fn alloc_stmt(&mut self, kind: StmtKind, span: Span) -> StmtId {
        let kind = if self.heights.add(span) {
            kind
        } else {
            StmtKind::Error
        };
        let id = StmtId(to_index(self.stmts.len()));
        self.stmts.push(Stmt { kind, span });
        id
    }

    /// Adds an item.
    pub(crate) fn alloc_item(&mut self, mut item: Item) -> ItemId {
        if !self.heights.add(item.span) {
            item.kind = ItemKind::Error;
        }
        let id = ItemId(to_index(self.items.len()));
        self.items.push(item);
        id
    }

    /// Sets the height limit, before any node is added.
    pub(crate) fn limit_height(&mut self, max: u32) {
        self.heights.limit(max);
    }

    /// Where the tree first grew past the height limit, at the end of a
    /// parse.
    pub(crate) fn finish_heights(&mut self) -> Option<Span> {
        self.heights.finish()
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

    /// How many items the list started at `mark` has so far.
    pub(crate) fn list_len<T: ListStore>(&self, mark: &ListMark<T>) -> usize {
        T::scratch(self).len() - mark.top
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

    /// Drops the list started at `mark`, for one that is parsed but not
    /// kept.
    pub(crate) fn list_discard<T: ListStore>(&mut self, mark: ListMark<T>) {
        T::scratch_mut(self).truncate(mark.top);
    }

    /// Makes a list of a single item.
    pub(crate) fn list_one<T: ListStore>(&mut self, item: T) -> List<T> {
        let mark = self.list_mark();
        self.list_push(item);
        self.list_finish(mark)
    }
}

/// Implements [`ListItem`] and [`ListStore`] for a type and its pool field.
macro_rules! list_item {
    ($item:ty, $field:ident) => {
        impl ListItem for $item {
            fn pool(ast: &Ast) -> &[Self] {
                &ast.$field
            }
        }

        impl ListStore for $item {
            fn scratch(ast: &Ast) -> &Vec<Self> {
                &ast.scratch.$field
            }

            fn scratch_mut(ast: &mut Ast) -> &mut Vec<Self> {
                &mut ast.scratch.$field
            }

            fn pool_and_scratch(ast: &mut Ast) -> (&mut Vec<Self>, &mut Vec<Self>) {
                (&mut ast.$field, &mut ast.scratch.$field)
            }
        }
    };
}

list_item!(ExprId, expr_ids);
list_item!(TypeId, type_ids);
list_item!(PatId, pat_ids);
list_item!(StmtId, stmt_ids);
list_item!(ItemId, item_ids);
list_item!(Param, item_params);
list_item!(Attribute, attributes);
list_item!(UseTree, use_trees);
list_item!(Variant, variants);
list_item!(PathSegment, segments);
list_item!(FieldInit, field_inits);
list_item!(FieldPat, field_pats);
list_item!(ShapeField, shape_fields);
list_item!(ConstArg, const_args);
list_item!(AssocConstraint, assoc_constraints);
list_item!(GenericParam, generic_params);
list_item!(Lifetime, lifetimes);
list_item!(WorldEntry, world_entries);
list_item!(MatchArm, arms);
list_item!(BinaryTerm, binary_terms);
list_item!(PipeStage, pipe_stages);
list_item!(IfArm, if_arms);
list_item!(Capture, captures);
list_item!(ClosureParam, params);
