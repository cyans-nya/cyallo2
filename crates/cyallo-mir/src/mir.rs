//! The MIR data types: a control-flow graph of basic blocks for each body.
//!
//! *Adapted from Rust's MIR.* Every intermediate result lands in a local;
//! a block is a run of [`Statement`]s ended by one [`Terminator`]. A
//! [`Place`] is a pure address calculation. Reading a property of an
//! `object` or `dynamic` value is not a place but an explicit operation,
//! [`Rvalue::GetProp`], with a feedback slot for its inline cache.

use derive_where::derive_where;
use std::alloc::Allocator;
use std::sync::Arc;

use cyallo_air::DefId;
use cyallo_air::program::FileId;
use cyallo_air::types::{Chosen, TyId};
use cyallo_hir::hir::{AllocKind, BinaryOp, CaptureMode, CastKind, LitKind, UnaryOp};
use cyallo_hir::{ExprId, Operator};
use cyallo_lexer::{Span, Symbol};
use smol_str::{SmolStr, format_smolstr};

/// What the lists of a [`Mir`](crate::Mir) can be allocated with: `Global`,
/// or a handle such as `&Heap`, which is why it is `Clone`.
pub trait MirAlloc: Allocator + Clone {}

impl<A: Allocator + Clone> MirAlloc for A {}

/// `items`, as a list in `alloc`.
pub fn collect_in<T, A: MirAlloc>(items: impl IntoIterator<Item = T>, alloc: A) -> Vec<T, A> {
    let mut list = Vec::new_in(alloc);
    list.extend(items);
    list
}

/// Declares a typed index.
macro_rules! index {
    ($(#[$doc:meta])* $name:ident) => {
        $(#[$doc])*
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
        pub struct $name(pub u32);

        impl $name {
            /// The position, for indexing a `Vec`.
            pub fn index(self) -> usize {
                self.0 as usize
            }
        }
    };
}

index!(
    /// A local of a body: `_0` is the return value, then the arguments,
    /// then user variables and temporaries.
    LocalId
);
index!(
    /// A basic block of a body.
    BlockId
);
index!(
    /// A body in a [`Mir`](crate::Mir).
    BodyId
);
index!(
    /// A feedback-vector slot, for a dynamic operation's inline cache.
    FeedbackSlot
);

impl LocalId {
    /// `_0`, the return value.
    pub const RETURN: Self = Self(0);
}

impl BlockId {
    /// `bb0`, where a body starts.
    pub const START: Self = Self(0);
}

/// What a body is the code of.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BodyOwner {
    /// A `fn` or `proc`.
    Routine(DefId),
    /// A `const` item's value.
    Const(DefId),
    /// An expression written in a type in the item `owner`, as `N + 1` in
    /// `[N + 1]u8`, run while checking as a `const` of its own (Q44.8).
    Anon {
        /// The routine or `const` item it is written in.
        owner: DefId,
        /// The expression.
        expr: ExprId,
    },
    /// A closure written in another body.
    Closure {
        /// The body it is written in.
        parent: BodyId,
        /// The closure expression.
        expr: ExprId,
    },
}

/// One body: its locals and its control-flow graph.
#[derive_where(Clone)]
#[derive_where(Debug)]
pub struct Body<A: MirAlloc> {
    /// What it is the code of.
    pub owner: BodyOwner,
    /// The file it is written in.
    pub file: FileId,
    /// The whole routine, `const` or closure.
    pub span: Span,
    /// How many arguments follow `_0`. A closure's first is its captures.
    pub arg_count: u32,
    /// Every local, by [`LocalId`].
    pub locals: Vec<LocalDecl, A>,
    /// Every block, by [`BlockId`]; `bb0` is the start.
    pub blocks: Vec<BlockData<A>, A>,
    /// How many feedback slots its dynamic operations use.
    pub feedback_slots: u32,
    /// What inlining it would cost, worked out once its drops are
    /// elaborated; not inlined until then.
    pub inline: crate::inline::InlineInfo,
    /// The locals live at each point, worked out with `inline`; empty
    /// until then.
    pub live_in: crate::liveness::LiveIn<A>,
}

impl<A: MirAlloc> Body<A> {
    /// What the body's lists are allocated with.
    pub fn alloc(&self) -> A {
        self.locals.allocator().clone()
    }

    /// The place that is the local `id` itself.
    pub fn place(&self, id: LocalId) -> Place<A> {
        Place::local(id, self.alloc())
    }

    /// Which locals some statement or branch reads or writes, `a[i]`'s
    /// `i` included; storage markers don't count.
    pub fn mentioned(&self) -> Vec<bool> {
        let mut mentioned = vec![false; self.locals.len()];
        crate::dataflow::visit_places(self, &mut |place| {
            mentioned[place.local.index()] = true;
            for step in &place.projection {
                if let Projection::Index(index) = step {
                    mentioned[index.index()] = true;
                }
            }
        });
        mentioned
    }

    /// The local `id`.
    pub fn local(&self, id: LocalId) -> &LocalDecl {
        &self.locals[id.index()]
    }

    /// The block `id`.
    pub fn block(&self, id: BlockId) -> &BlockData<A> {
        &self.blocks[id.index()]
    }

    /// Every block's id, in order.
    pub fn block_ids(&self) -> impl DoubleEndedIterator<Item = BlockId> + use<A> {
        (0..self.blocks.len() as u32).map(BlockId)
    }
}

/// What a local holds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LocalKind {
    /// `_0`.
    Return,
    /// An argument.
    Arg,
    /// A variable the user named, or a binding `<_n>` a desugaring made.
    User,
    /// An intermediate result.
    Temp,
    /// A drop flag: whether a value that may have moved is still there.
    DropFlag,
    /// A temporary holding an enum's tag.
    Tag,
    /// A copy of the `gc` pointer a reference is borrowed through, set
    /// once: it keeps the object alive until its `StorageDead`, by when
    /// the reference must be gone (B5.5).
    Hold,
}

/// The name of a user variable.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LocalName {
    /// A name the user wrote.
    Ident(Symbol),
    /// A desugaring's binding `<_n>`.
    Generated(u32),
    /// `self`.
    SelfValue,
}

impl LocalName {
    /// The closure field that keeps a captured generated binding `<_n>`:
    /// a name no user can write. Only `|>`'s `$` lets code in a closure
    /// read one.
    pub fn generated_field(n: u32) -> SmolStr {
        format_smolstr!("<_{n}>")
    }

    /// How a diagnostic names the variable, or the closure field, spelled
    /// `text`: a generated binding is `$`, the only one user code reaches.
    pub fn shown(text: String) -> String {
        if text.starts_with("<_") {
            "$".to_owned()
        } else {
            text
        }
    }
}

/// One local.
#[derive(Clone, Debug)]
pub struct LocalDecl {
    /// What it holds.
    pub kind: LocalKind,
    /// Its type, or what it refers to where [`Self::borrow`] is set;
    /// [`TyId::NONE`] where checking gave none.
    pub ty: TyId,
    /// Set on a temporary that holds a reference MIR takes itself, to a
    /// [`Self::ty`].
    pub borrow: Option<Borrow>,
    /// Its name, for a user variable or argument.
    pub name: Option<LocalName>,
    /// True if it may be assigned more than once (`let mut`).
    pub mutable: bool,
    /// True if its type is `Copy`, so reading it never moves it.
    pub copy: bool,
    /// Set on a `frozen gc ref` that a reference was made through (B5.7):
    /// lowering keeps it in memory, live wherever the body is, since it is
    /// what keeps the object.
    pub kept: bool,
    /// Where it is declared, or the expression a temporary holds.
    pub span: Span,
}

/// A reference MIR takes itself.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Borrow {
    /// True for a `&mut`.
    pub mutable: bool,
    /// True if it is a `&[]T` of [`LocalDecl::ty`]: an array seen as a
    /// slice, as a method of `[]T` called on it takes it.
    pub slice: bool,
}

/// One basic block.
#[derive_where(Clone)]
#[derive_where(Debug)]
pub struct BlockData<A: MirAlloc> {
    /// The statements, in order, each with exactly one successor.
    pub statements: Vec<Statement<A>, A>,
    /// The branch that ends it.
    pub terminator: Terminator<A>,
}

/// A statement and the source it came from.
#[derive_where(Clone)]
#[derive_where(Debug)]
pub struct Statement<A: MirAlloc> {
    /// What it does.
    pub kind: StatementKind<A>,
    /// The source it came from.
    pub span: Span,
}

/// The kinds of statement.
#[derive_where(Clone)]
#[derive_where(Debug)]
pub enum StatementKind<A: MirAlloc> {
    /// `place = rvalue`.
    Assign(Place<A>, Rvalue<A>),
    /// The local's slot comes into use.
    StorageLive(LocalId),
    /// The local's slot is free; reading it again is a bug.
    StorageDead(LocalId),
    /// `set_prop(object, "name", value, feedback: #n)`: writes a property
    /// of an `object` or `dynamic` value, adding it if it isn't there.
    SetProp {
        /// The object, or a view of it.
        object: Operand<A>,
        /// The property.
        name: Symbol,
        /// The value written.
        value: Operand<A>,
        /// Its inline cache.
        feedback: FeedbackSlot,
    },
}

/// A location in memory: a local and a path into it.
#[derive_where(Clone)]
#[derive_where(Debug, PartialEq, Eq, Hash)]
pub struct Place<A: MirAlloc> {
    /// The local it starts at.
    pub local: LocalId,
    /// The steps from there, in order.
    pub projection: Vec<Projection, A>,
}

impl<A: MirAlloc> Place<A> {
    /// The local itself.
    pub fn local(local: LocalId, alloc: A) -> Self {
        Self {
            local,
            projection: Vec::new_in(alloc),
        }
    }

    /// This place, one step further.
    pub fn project(&self, step: Projection) -> Self {
        let mut projection = self.projection.clone();
        projection.push(step);
        Self {
            local: self.local,
            projection,
        }
    }

    /// True if the place goes through a reference or pointer.
    pub fn has_deref(&self) -> bool {
        self.projection
            .iter()
            .any(|p| matches!(p, Projection::Deref))
    }
}

/// One step of a [`Place`].
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Projection {
    /// `p.*`: what a reference or pointer refers to.
    Deref,
    /// `.name`: a field at a fixed offset, of a record or of an object's
    /// declared fields.
    Field(Symbol),
    /// `.0`: an element of a tuple.
    TupleField(u32),
    /// `[i]`: an element of an array or slice, at the index in a local.
    Index(LocalId),
    /// `as Variant`: the payload of the `index`-th variant of an enum.
    Downcast {
        /// The variant's position.
        index: u32,
        /// Its name, for printing.
        name: Option<Symbol>,
    },
}

/// An argument of an [`Rvalue`]: a constant or a place.
#[derive_where(Clone)]
#[derive_where(Debug, PartialEq)]
pub enum Operand<A: MirAlloc> {
    /// Reads the place, leaving it as it is: its type is `Copy`.
    Copy(Place<A>),
    /// Reads the place and moves out of it.
    Move(Place<A>),
    /// A constant.
    Constant(Constant<A>),
}

/// A value known before running.
#[derive_where(Clone)]
#[derive_where(Debug, PartialEq)]
pub enum Constant<A: MirAlloc> {
    /// A literal, as written.
    Lit {
        /// Which kind.
        kind: LitKind,
        /// The source text, with a leading `-` for a negated pattern.
        text: SmolStr,
        /// The type checking gave it, as `f64` for `2.0` passed where a
        /// generic `T` is wanted; [`TyId::NONE`] where none did, so it
        /// takes the type of where it goes.
        ty: TyId,
    },
    /// A text literal, its escapes turned into what they mean: a `&utf8`,
    /// or a `&utf16` when `utf16`.
    Text {
        /// What it stands for.
        value: SmolStr,
        /// True for a `&utf16`.
        utf16: bool,
    },
    /// `()`.
    Unit,
    /// A routine, as a value or the callee of a call, with the `impl`s
    /// that met its bounds where it is named.
    Routine(DefId, Vec<Chosen, A>),
    /// A `const` item's value.
    Const(DefId),
    /// An argument of a `const` parameter, as checking evaluated it.
    ConstArg(FileId, ExprId),
    /// A `const` parameter or a generic value parameter, `N` in
    /// `[N: usize]`: known per instantiation, since MIR stays generic.
    Param {
        /// The routine or `impl`.
        def: DefId,
        /// Its position.
        index: u32,
        /// True for a parameter in brackets, false for `const N: T`.
        generic: bool,
    },
    /// A type used as a value.
    Type(TyId),
    /// A variant with a payload, as its constructor: `Some` in
    /// `xs.map(Some)`.
    Variant {
        /// The enum's type.
        ty: TyId,
        /// The variant's position.
        index: u32,
        /// Its name, for printing.
        name: Option<Symbol>,
    },
    /// An expression AIR could not give a meaning, already reported.
    Error,
}

/// Something that computes a value.
#[derive_where(Clone)]
#[derive_where(Debug, PartialEq)]
pub enum Rvalue<A: MirAlloc> {
    /// The operand itself.
    Use(Operand<A>),
    /// `&place` or `&mut place`.
    Ref {
        /// True for `&mut`.
        mutable: bool,
        /// What is borrowed.
        place: Place<A>,
        /// True for a two-phase `&mut` (`docs/borrow_check.md`, B2.6): a
        /// method's automatic `&mut self`, or the `&mut` a compound
        /// assignment's operator method takes.
        two_phase: bool,
    },
    /// `left op right` on primitive types. `&&` and `||` never appear:
    /// they branch.
    Binary(BinaryOp, Operand<A>, Operand<A>),
    /// `-x` or `!x` on a primitive type.
    Unary(UnaryOp, Operand<A>),
    /// `x as T` or `x as? T`.
    Cast {
        /// `as` or `as?`.
        kind: CastKind,
        /// The value converted.
        operand: Operand<A>,
        /// The target type.
        ty: TyId,
    },
    /// A reference seen as a reference to a trait object: `&p` given
    /// where `&dyn Show` is wanted. The `impl`s chosen for the value's
    /// type, one for each trait of the object and their supertraits, in
    /// order, make its vtable.
    ToDyn {
        /// The reference.
        operand: Operand<A>,
        /// The type it becomes, `&dyn Show`.
        ty: TyId,
        /// The `impl`s chosen.
        chosen: Vec<Chosen, A>,
    },
    /// A tuple, array, record or variant built from its parts.
    Aggregate(Aggregate<A>, Vec<Operand<A>, A>),
    /// `[value; count]`.
    Repeat(Operand<A>, Operand<A>),
    /// Which variant an enum value is, as its position.
    Discriminant(Place<A>),
    /// The number of elements of an array or slice.
    Len(Place<A>),
    /// `gc ref place` or `frozen gc ref place` (Q34.5): the object the
    /// last `gc` pointer in the place points to, and where in it the place
    /// lies.
    GcRef {
        /// Written `frozen gc ref`.
        frozen: bool,
        /// The place.
        place: Place<A>,
    },
    /// `gc value`, `frozen gc value` or `rc value`.
    Alloc(AllocKind, Operand<A>),
    /// Reads a property of an `object` or `dynamic` value, through its
    /// shape and inline cache.
    GetProp {
        /// The object, or a view of it.
        object: Operand<A>,
        /// The property.
        name: Symbol,
        /// Its inline cache.
        feedback: FeedbackSlot,
    },
    /// `delete object.name`: removes a property, giving a `Result`.
    DeleteProp {
        /// The object, or a view of it.
        object: Operand<A>,
        /// The property.
        name: Symbol,
        /// Its inline cache.
        feedback: FeedbackSlot,
    },
    /// A closure value: its body and what it captures.
    Closure {
        /// The closure's body.
        body: BodyId,
        /// Each capture, in order: the first field of the closure's
        /// environment, then the next.
        captures: Vec<Capture<A>, A>,
    },
    /// `base.[args]`, dynamic specialization (Q21, not designed yet).
    Specialize(Operand<A>),
}

/// One value a closure captures.
#[derive_where(Clone)]
#[derive_where(Debug, PartialEq)]
pub struct Capture<A: MirAlloc> {
    /// The name inside the closure.
    pub name: LocalName,
    /// How: by value, `&`, `&mut` or `weak`. A `fn` closure copies.
    pub mode: CaptureMode,
    /// What is captured.
    pub operand: Operand<A>,
}

/// What an [`Rvalue::Aggregate`] builds.
#[derive_where(Clone)]
#[derive_where(Debug, PartialEq)]
pub enum Aggregate<A: MirAlloc> {
    /// `(a, b)`.
    Tuple,
    /// `[a, b]`.
    Array,
    /// A record (or an `object`'s declared fields), field by field, in the
    /// order written. `rest` is a bare trailing `..`.
    Record {
        /// The record's type.
        ty: TyId,
        /// The fields' names, one per operand.
        fields: Vec<Symbol, A>,
        /// True for a bare trailing `..`.
        rest: bool,
    },
    /// A variant of an enum, with its payload as the one operand, if any.
    Variant {
        /// The enum's type.
        ty: TyId,
        /// The variant's position.
        index: u32,
        /// Its name, for printing.
        name: Option<Symbol>,
    },
}

/// What a call calls.
#[derive_where(Clone)]
#[derive_where(Debug, PartialEq)]
pub enum Callee<A: MirAlloc> {
    /// A known routine. A trait member stays the trait's: MIR is generic,
    /// and the `impl` is chosen per type later.
    Routine(DefId),
    /// A routine value: a closure, or a parameter of routine type.
    Value(Operand<A>),
    /// A method of an operator's trait: `Add::add`.
    Operator(Operator),
    /// A method of an `object` or `dynamic` value, looked up through its
    /// shape.
    Prop {
        /// The object, or a view of it.
        object: Operand<A>,
        /// The method's name.
        name: Symbol,
        /// Its inline cache.
        feedback: FeedbackSlot,
    },
    /// What `Type::[..]` (`FromList::from_list`) or `Type::{ .. }`
    /// (`FromFields::from_fields`) calls, for the type `ty`.
    Init {
        /// True for `::[..]`, false for `::{ .. }`.
        list: bool,
        /// The type built.
        ty: TyId,
    },
    /// A path AIR left for later, as written.
    Path(FileId, ExprId),
}

/// The branch that ends a block.
#[derive_where(Clone)]
#[derive_where(Debug)]
pub struct Terminator<A: MirAlloc> {
    /// What it does.
    pub kind: TerminatorKind<A>,
    /// The source it came from.
    pub span: Span,
}

/// The kinds of branch.
#[derive_where(Clone)]
#[derive_where(Debug)]
pub enum TerminatorKind<A: MirAlloc> {
    /// Goes on to `target`.
    Goto(BlockId),
    /// Goes to the target whose value the operand has, or `otherwise`.
    /// A `bool` is `0` or `1`; an enum's discriminant is its variant's
    /// position.
    Switch {
        /// The value tested.
        discr: Operand<A>,
        /// Each value and where it goes.
        targets: Vec<(u128, BlockId), A>,
        /// Where any other value goes.
        otherwise: BlockId,
    },
    /// Calls `callee` with `args`, writes the result to `dest`, and goes on
    /// to `target`; `None` when the callee never returns.
    Call {
        /// What is called.
        callee: Callee<A>,
        /// The arguments.
        args: Vec<Operand<A>, A>,
        /// Where the result goes.
        dest: Place<A>,
        /// Where to go after.
        target: Option<BlockId>,
        /// The `impl` that met each bound of a generic callee's type
        /// parameters, where one did.
        chosen: Vec<Chosen, A>,
        /// The generic parameter whose bound gave a trait's member called
        /// here, by the item declaring it and its index, for the borrow
        /// checker to take the trait's arguments from.
        via: Option<(DefId, u32)>,
        /// The types checking gave the callee's generic parameters, by
        /// position; empty where it has none.
        generics: Arc<[TyId]>,
    },
    /// Runs the destructor of the value at `place`, then goes on.
    Drop {
        /// What is dropped.
        place: Place<A>,
        /// Where to go after.
        target: BlockId,
    },
    /// Leaves the body, giving `_0`.
    Return,
    /// Can never be reached.
    Unreachable,
}

impl<A: MirAlloc> TerminatorKind<A> {
    /// Where it may go next.
    pub fn successors(&self) -> impl Iterator<Item = BlockId> + '_ {
        let (cases, last): (&[(u128, BlockId)], Option<BlockId>) = match self {
            Self::Goto(t) | Self::Drop { target: t, .. } => (&[], Some(*t)),
            Self::Switch {
                targets, otherwise, ..
            } => (targets, Some(*otherwise)),
            Self::Call { target, .. } => (&[], *target),
            Self::Return | Self::Unreachable => (&[], None),
        };
        cases.iter().map(|&(_, t)| t).chain(last)
    }

    /// Every successor, to rewrite.
    pub fn successors_mut(&mut self) -> Vec<&mut BlockId> {
        match self {
            Self::Goto(t) | Self::Drop { target: t, .. } => vec![t],
            Self::Switch {
                targets, otherwise, ..
            } => targets
                .iter_mut()
                .map(|(_, t)| t)
                .chain(std::iter::once(otherwise))
                .collect(),
            Self::Call { target, .. } => target.iter_mut().collect(),
            Self::Return | Self::Unreachable => Vec::new(),
        }
    }
}
