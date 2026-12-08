//! Types, stage 1 of type checking: every type written in the program
//! turned into one table, and every item's signature (Q26).
//!
//! What is here needs no evaluation. A type-building call such as
//! `List(i32)` stays an application, [`TyKind::Apply`]; running it, with
//! its parameters as symbols, is stage 2. An array's length stays the
//! expression written. A path through a type, `T::Item`, stays as written
//! too ([`TyKind::Deferred`]).
//!
//! Types are hash-consed, so two equal types have one [`TyId`].
//!
//! Reported here: a path in type position that names no type, a type
//! built by a call with the wrong number or kind of arguments, arguments on
//! something that takes none, and a `const` type alias that refers to
//! itself.

use rustc_hash::{FxHashMap as HashMap, FxHashSet as HashSet};
use std::sync::Arc;

use cyallo_hir::hir::{
    ConstArg, ExprKind, GenericParamKind, ItemKind, List, ParamKind, PointerKind, RoutineKind,
    SelfMode, ShapeKind, TypeKind,
};
use cyallo_hir::{ExprId, Hir, ItemId, TypeId};
use cyallo_lexer::{Span, Symbol};

use crate::error::{AirError, ArgKind};
use crate::prim::Prim;
use crate::program::{FileId, Program, to_index};
use crate::res::{DefId, Local, Res};
use crate::resolve::Resolution;

mod check;
pub mod comptime;
mod eval;
mod fields;
mod show;
mod values;
mod written;

pub use comptime::{ConstValue, MAX_CALL_DEPTH, Value};
pub use eval::children;
use eval::children as eval_children;
pub use eval::{Expansion, FUEL, MAX_NESTING};

/// A type in a [`TypeTable`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct TyId(u32);

impl TyId {
    /// No type: a slot no body filled.
    pub const NONE: Self = Self(u32::MAX);

    /// Its number in the table, to carry it as data, as a type value
    /// run while checking does (Q44.8).
    pub fn to_raw(self) -> u32 {
        self.0
    }

    /// The id whose number is `raw`, as [`TyId::to_raw`] gave it.
    pub fn from_raw(raw: u32) -> Self {
        Self(raw)
    }
}

/// The bit that marks a [`TyId`] as an inference variable.
const VAR_FLAG: u32 = 1 << 31;

/// A lifetime in a type.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Region {
    /// `'a`, by its name with the quote.
    Named(Symbol),
    /// `'_`.
    Anonymous,
    /// None written; elision decides (Q33).
    Elided,
}

/// One argument of a type built by a call.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum TyArg {
    /// A type: `i32` in `List(i32)`.
    Ty(TyId),
    /// A value, still as written: `16` in `Buf(16)`, or a `const` named by
    /// a path.
    Value(Written),
    /// A lifetime: `'a` in `Parser('a, i32)`.
    Region(Region),
}

/// Something as written in a file, for stage 2 to evaluate.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Written {
    /// An expression.
    Expr(FileId, ExprId),
    /// A path written where a type could be, that names a value.
    Path(FileId, TypeId),
    /// A count known when checking: an array literal's number of elements.
    Count(u32),
    /// An expression written in a type-building `fn`'s body that computes
    /// from its parameters, as `N as usize` in `[N as usize]u8`, for one
    /// call's arguments (Q44.10): what expanding the call makes of it,
    /// evaluated for those arguments.
    Applied(AppliedId),
}

/// An [`Applied`] in the table.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct AppliedId(u32);

/// An expression written in a type-building `fn`'s body that computes
/// from its parameters, with one call's arguments for them.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Applied {
    /// The file the expression is in.
    pub file: FileId,
    /// The expression.
    pub expr: ExprId,
    /// The type-building `fn`.
    pub def: DefId,
    /// The call's arguments, one per parameter.
    pub args: Arc<[TyArg]>,
}

/// The computed markers a record, object, view or enum gives up in its
/// header, `record: !Plain + !Send { .. }` (Q34.4): a promise its author
/// makes rather than an accident of its fields. A bit for each of
/// [`GivenUp::MARKERS`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct GivenUp(u8);

impl GivenUp {
    /// The markers a type may give up, by name. `Sized` follows from the
    /// fields alone, and `Copy` is opted into, not computed.
    pub const MARKERS: [&'static str; 4] = ["Plain", "Owned", "Send", "Sync"];

    /// None given up.
    pub const NONE: GivenUp = GivenUp(0);

    /// The bit for the marker `name`, if a type may give it up.
    fn bit(name: &str) -> Option<u8> {
        Self::MARKERS
            .iter()
            .position(|&m| m == name)
            .map(|i| 1 << i)
    }

    /// True if a type may give up the marker `name`.
    pub fn can_give_up(name: &str) -> bool {
        Self::bit(name).is_some()
    }

    /// These with the marker `name` too; unchanged if it isn't one a type
    /// may give up.
    #[must_use]
    pub fn with(self, name: &str) -> GivenUp {
        GivenUp(self.0 | Self::bit(name).unwrap_or(0))
    }

    /// True if the marker `name` is given up.
    pub fn contains(self, name: &str) -> bool {
        Self::bit(name).is_some_and(|b| self.0 & b != 0)
    }

    /// True if none is given up.
    pub fn is_empty(self) -> bool {
        self.0 == 0
    }

    /// The bits, one for each of [`GivenUp::MARKERS`] in order: how a type
    /// value run while checking carries them (Q44.8).
    pub fn bits(self) -> u8 {
        self.0
    }

    /// The set the bits `bits` give, as [`GivenUp::bits`] makes them;
    /// bits past the markers are dropped.
    pub fn from_bits(bits: u8) -> GivenUp {
        GivenUp(bits & ((1 << Self::MARKERS.len()) - 1))
    }

    /// These and `other` together.
    #[must_use]
    pub fn union(self, other: GivenUp) -> GivenUp {
        GivenUp(self.0 | other.0)
    }

    /// The names given up, in [`GivenUp::MARKERS`] order.
    pub fn names(self) -> impl Iterator<Item = &'static str> {
        Self::MARKERS
            .into_iter()
            .enumerate()
            .filter(move |&(i, _)| self.0 & (1 << i) != 0)
            .map(|(_, m)| m)
    }
}

/// Writes a type's header of the markers it gives up, `: !Plain + !Send`,
/// or nothing if it gives up none.
fn given_up_header(out: &mut String, given_up: GivenUp) {
    for (i, name) in given_up.names().enumerate() {
        out.push_str(if i == 0 { ": !" } else { " + !" });
        out.push_str(name);
    }
}

/// One field of a record, object or view type.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct FieldTy {
    /// The name.
    pub name: Symbol,
    /// The type.
    pub ty: TyId,
    /// `name?: T` in `dynamic`.
    pub optional: bool,
}

/// An enum's variant: its name, and its payload's type if it has one.
pub type Variant = (Symbol, Option<TyId>);

/// What a type is. Its lists are shared, so a copy of a kind costs no
/// allocation.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum TyKind {
    /// A type that was already reported, or that no name resolves.
    Error,
    /// A built-in type, such as `i32`, `utf8` or `type`.
    Prim(Prim),
    /// `()`, `(T,)` or `(A, B)`.
    Tuple(Arc<[TyId]>),
    /// `[N]T`.
    Array {
        /// The element type.
        elem: TyId,
        /// The length, as written.
        len: Written,
    },
    /// `[]T`, unsized.
    Slice(TyId),
    /// `&'a T` or `&'a mut T`.
    Ref {
        /// Its lifetime.
        region: Region,
        /// True for `&mut`.
        mutable: bool,
        /// What it refers to.
        inner: TyId,
    },
    /// `gc T`, `frozen gc T`, `rc T` and the other pointer forms.
    Pointer {
        /// Which pointer.
        kind: PointerKind,
        /// What it points to.
        inner: TyId,
    },
    /// A named type: a `const` item whose value is a record, object,
    /// enum, trait or world.
    Named(DefId),
    /// A type a call builds, not evaluated yet: `List(i32)`.
    Apply {
        /// The type-building routine.
        def: DefId,
        /// Its arguments.
        args: Arc<[TyArg]>,
    },
    /// The type a `const` gives, which only evaluation can tell.
    Const(DefId),
    /// `T` from `[T]`, the `index`-th generic parameter of `def`.
    Param {
        /// The routine or `impl`.
        def: DefId,
        /// Its position in the brackets.
        index: u32,
    },
    /// `T` from `const T: type`, the `index`-th parameter of `def`.
    ConstParam {
        /// The routine.
        def: DefId,
        /// Its position among the parameters.
        index: u32,
    },
    /// `Self`.
    SelfTy,
    /// A path that goes on through a type, `T::Item`, as written.
    Deferred(FileId, TypeId),
    /// A bound with constraints on associated `const`s:
    /// `Iterator[Item = T]` (S34).
    Constrained {
        /// The trait.
        base: TyId,
        /// Each associated `const` and its value.
        constraints: Arc<[(Symbol, TyId)]>,
    },
    /// A record, object or view written in place. A record is the type
    /// of the expression that wrote it, [`Site`]; an anonymous record (the
    /// type of a `.{ .. }` nothing gave a type), an object and a view are
    /// their fields.
    Shape {
        /// Which kind.
        kind: ShapeKind,
        /// Where a record is written, which makes it a type of its own.
        site: Site,
        /// Its fields, in order.
        fields: Arc<[FieldTy]>,
        /// `..` at the end of a `dynamic` view.
        open: bool,
        /// The markers its header gives up: `record: !Plain { .. }`.
        given_up: GivenUp,
    },
    /// An enum written in place, the markers its header gives up, and
    /// where it is written, which makes it a type of its own.
    Enum(Arc<[Variant]>, GivenUp, Site),
    /// A trait or world written inline rather than as a `const`'s value.
    Inline(FileId, TypeId),
    /// `dyn A + B`.
    Dyn(Arc<[TyId]>),
    /// `A + B`, where a bound goes.
    Bounds(Arc<[TyId]>),
    /// `?Sized`, where a bound goes: the parameter may be unsized (Q41.3).
    Maybe(TyId),
    /// An inference variable, while a body is checked (stage 3).
    Var(u32),
    /// A literal whose type nothing fixed: `{integer}` or `{float}`.
    Literal(LitTy),
    /// A type stage 3 doesn't know yet, as the result of a method call
    /// before methods are checked. Never reported.
    Unknown,
    /// `fn(A) -> R`, `proc(A) -> R` or `unsafe proc(A) -> R`.
    Routine {
        /// Which kind.
        kind: RoutineKind,
        /// The parameter types.
        params: Arc<[TyId]>,
        /// The return type; `()` when none is written.
        ret: TyId,
    },
}

/// Where a `record { .. }` or `enum { .. }` expression is written. Each
/// one is a type of its own, wherever it is written, inline ones too
/// ("Type identity" in the design note); `None` is an anonymous record,
/// the type of a `.{ .. }` literal nothing gave a type, which may later
/// become a record type with the same fields, and any object or view,
/// which are their fields.
pub type Site = Option<(FileId, TypeId)>;

/// The type of a numeric literal nothing fixed (Q26.3).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum LitTy {
    /// An integer literal: it fits any numeric type its value fits.
    Int,
    /// A float literal: it fits any float type.
    Float,
}

/// What kind of named type a `const` defines.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NominalKind {
    /// `record { .. }`.
    Record,
    /// `object { .. }`.
    Object,
    /// `dynamic { .. }`.
    Dynamic,
    /// `enum { .. }`.
    Enum,
    /// `trait { .. }`.
    Trait,
    /// `world { .. }`.
    World,
}

/// What a `const` item is, as far as types go.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ConstClass {
    /// It defines a named type: `const Point = record { .. };`.
    Nominal(NominalKind),
    /// It names another type: `const Meters = f64;`.
    Alias(TyId),
    /// Its value is a type that only evaluation can tell.
    Computed,
    /// Its value is not a type.
    Value,
}

/// One parameter in a routine's brackets.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GenericSig {
    /// `T` or `T: Bound`. `is_type` is false for a value, as in `[N: usize]`.
    Type {
        /// The name.
        name: Symbol,
        /// The bound, if written.
        bound: Option<TyId>,
        /// True if it stands for a type.
        is_type: bool,
    },
    /// `'a`, with the lifetimes it outlives.
    Lifetime {
        /// The lifetime.
        name: Symbol,
        /// What it outlives.
        outlives: Vec<Symbol>,
    },
}

/// One parameter in a routine's parentheses.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ParamSig {
    /// `pat: T`.
    Value(TyId),
    /// `const N: T`. `is_type` is true when it stands for a type.
    Const {
        /// The name.
        name: Symbol,
        /// The type, such as `type` or `usize`.
        ty: TyId,
        /// True if it stands for a type.
        is_type: bool,
    },
    /// `self`, `&self` or `&mut self`.
    SelfShort(SelfMode),
    /// `self: T`.
    SelfTyped(TyId),
    /// `'a`, in a type-building routine.
    Lifetime(Symbol),
}

/// A routine's signature.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RoutineSig {
    /// `fn`, `proc` or `unsafe proc`.
    pub kind: RoutineKind,
    /// The parameters in brackets.
    pub generics: Vec<GenericSig>,
    /// The parameters in parentheses.
    pub params: Vec<ParamSig>,
    /// The return type; `()` when none is written.
    pub ret: TyId,
    /// True if it returns `type`: a call of it is a type.
    pub builds_type: bool,
}

/// Every type in a program, and every item's signature.
#[derive(Debug, Default)]
pub struct TypeTable {
    kinds: Vec<TyKind>,
    ids: HashMap<TyKind, TyId>,
    /// For each type, whether an inference variable is inside it, so
    /// resolving a type without one costs nothing.
    has_var: Vec<bool>,
    /// `TyKind::Var(n)` at `n`. A variable's id is [`VAR_FLAG`] plus its
    /// number, which counts from zero in each body: once a body is finished
    /// its types hold no variables, so the next body can reuse the numbers,
    /// and variables are never hashed.
    var_kinds: Vec<TyKind>,
    /// The type of each type written in a file.
    pub written: HashMap<(FileId, TypeId), TyId>,
    /// What each `const` item is.
    pub consts: HashMap<DefId, ConstClass>,
    /// The type each expression of type `type` names, as `u8` or `List(T)`
    /// in a type-building `fn`'s body, for code run while checking (Q44.8).
    pub denoted: HashMap<(FileId, ExprId), TyId>,
    /// Each routine's signature.
    pub routines: HashMap<DefId, RoutineSig>,
    /// What each call of a type-building `fn` expands to (stage 2).
    /// Written only through [`TypeTable::record_expansion`], which keeps
    /// `instances` in step.
    pub expansions: HashMap<TyId, Expansion>,
    /// For each type-building `fn`, the calls of it in `expansions`: where
    /// a later stage finds an instance by its arguments.
    pub instances: HashMap<DefId, Vec<TyId>>,
    /// For each type-building `fn` with a body, which of its `const`
    /// parameters the body uses, one bit each: a call is the type its body
    /// makes from those, so two calls that differ only in another argument
    /// are one type, as in Zig ("Type identity", Q46.1).
    pub uses: HashMap<DefId, u64>,
    /// Each value written in a type that computes from parameters of the
    /// routine that holds it, as `N as usize` in `[N as usize]u8`, with
    /// that routine; a parameter alone is not one (Q44.10).
    pub reads_params: HashMap<Written, DefId>,
    /// Each expression of [`TypeTable::reads_params`] in a type-building
    /// `fn`, with the arguments of a call that expanded it.
    applied: Vec<Applied>,
    applied_ids: HashMap<Applied, AppliedId>,
    /// The type of each expression in a checked body (stage 3): for each
    /// file, by expression index; [`TyId::NONE`] where none was checked.
    expr_types: Vec<Vec<TyId>>,
    /// The type of each binding pattern in a checked body.
    pub local_types: HashMap<(FileId, cyallo_hir::PatId), TyId>,
    /// The type of each `const` that is a value, from its value when no
    /// type is written.
    pub const_types: HashMap<DefId, TyId>,
    /// What each `const` whose value is a computed type evaluated to.
    pub computed: HashMap<DefId, TyId>,
    /// The routine each method call (`x.m()`) and associated path
    /// (`Point::new`) in a checked body resolved to, for MIR.
    pub resolved: HashMap<(FileId, ExprId), Resolved>,
    /// Whether each type a checked body's expressions and locals have is
    /// `Copy`, for MIR. A type not known yet counts as `Copy`.
    pub copy: HashMap<TyId, bool>,
    /// The type of `self` in each method that takes it.
    pub self_types: HashMap<DefId, TyId>,
    /// Whether each type a reference points to is `Sized` (Q41.2), so the
    /// reference is an address alone rather than an address and a length.
    /// The target of every reference type in the table is here.
    pub sized: HashMap<TyId, bool>,
    /// Each array length and value argument written in a type that can be
    /// known while checking and is a number that fits, for the lowering.
    pub counts: HashMap<Written, u64>,
    /// Each array length and value argument written in a type that can be
    /// known while checking, whatever its type, for the lowering.
    pub values: HashMap<Written, ConstValue>,
    /// What each `const` that is a value evaluated to, for the lowering.
    /// One the evaluator can't run yet has no entry.
    pub const_values: HashMap<DefId, Value>,
    /// What each argument of a `const` parameter that isn't a type
    /// evaluated to, by the argument. One that passes the caller's own
    /// `const` parameter on has no entry: each instance has its own.
    pub const_args: HashMap<(FileId, ExprId), Value>,
    /// For each path in a checked body that names a generic routine, the
    /// `impl` that met each bound of its type parameters, where an `impl`
    /// did: the borrow checker proves what its header says there
    /// (`docs/borrow_check.md`, B4.6).
    pub chosen: HashMap<(FileId, ExprId), Vec<Chosen>>,
    /// Each expression whose value is seen as a trait object: a reference
    /// coerced to `&dyn Trait` (`docs/borrow_check.md`, B4.6).
    pub dyn_coercions: HashMap<(FileId, ExprId), DynCoercion>,
    /// Each expression whose value is an anonymous record that becomes a
    /// record type, by the type it becomes: MIR builds that record from
    /// its fields by name, since the two may list them in another order.
    pub record_conversions: HashMap<(FileId, ExprId), TyId>,
    /// The array each `Path::[..]` passes `FromList::from_list`, by the
    /// initializer: `[N]Item`, its items' type the `impl`'s `Item`.
    pub init_args: HashMap<(FileId, ExprId), TyId>,
}

/// A reference coerced to a reference to a trait object, as `&p` given
/// where `&dyn Show` is wanted.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DynCoercion {
    /// The type it becomes, `&dyn Show`.
    pub target: TyId,
    /// The type of the value behind the reference, `P`.
    pub source: TyId,
    /// The `impl` chosen for `source`, for each trait of the trait object
    /// and their supertraits, in order: the borrow checker proves each
    /// header against `source`, and lowering builds the vtable from them.
    pub chosen: Vec<Chosen>,
}

/// What an `impl` was chosen for.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ChosenFor {
    /// A type parameter of the routine or `impl`, by its index among its
    /// generics.
    Param(u32),
    /// The `Self` of a trait's member called here: an operator, a lang
    /// item such as `for`'s `next`, a method found in an `impl`.
    SelfType,
}

/// The `impl` that met a bound of a generic routine's type parameter, or
/// of an `impl`'s, or that a call of a trait's member chose for `Self`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Chosen {
    /// What it was chosen for.
    pub of: ChosenFor,
    /// The `impl` item.
    pub impl_def: DefId,
    /// The `impl`s that met the bounds of its own type parameters, where
    /// one did: `impl[T: Flush] Flush for Wrap(T)` is chosen for
    /// `Wrap(Pair('l, 's))` with the `impl` for `Pair('l, 's)`.
    pub nested: Vec<Chosen>,
}

/// What a method call or an associated path resolved to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Resolved {
    /// The routine: a member of an `impl`, or of a trait when the type is
    /// only known through its bounds.
    pub def: DefId,
    /// How many times a method call's receiver was dereferenced to find it.
    pub derefs: u32,
}

impl TypeTable {
    /// Records what the call `ty` expands to, and indexes it under its
    /// `fn` the first time.
    pub(crate) fn record_expansion(&mut self, ty: TyId, expansion: Expansion) {
        if self.expansions.insert(ty, expansion).is_none()
            && let TyKind::Apply { def, .. } = *self.kind(ty)
        {
            self.instances.entry(def).or_default().push(ty);
        }
    }

    /// The id of `kind` if it is in the table, without adding it: for a
    /// later stage, such as MIR, to name a type checking already made.
    pub fn find(&self, kind: &TyKind) -> Option<TyId> {
        self.ids.get(kind).copied()
    }

    /// True if the trait method `member` is in a trait object's vtable:
    /// it takes `&self` or `&mut self`, has no parameters in brackets, and
    /// names `Self` nowhere else, so a call through the object knows the
    /// types of everything it passes. Others can't be called through one.
    pub fn is_dyn_method(&self, member: DefId) -> bool {
        let Some(sig) = self.routines.get(&member) else {
            return false;
        };
        let by_ref = matches!(
            sig.params.first(),
            Some(ParamSig::SelfShort(
                cyallo_hir::hir::SelfMode::Ref | cyallo_hir::hir::SelfMode::RefMut
            ))
        );
        let others = sig.params.iter().skip(1).filter_map(|p| match p {
            ParamSig::Value(t) | ParamSig::SelfTyped(t) => Some(*t),
            _ => None,
        });
        by_ref
            && sig.generics.is_empty()
            && !others.chain([sig.ret]).any(|t| self.mentions_self(t, 0))
    }

    /// True if `ty` has `Self` inside it.
    fn mentions_self(&self, ty: TyId, depth: u32) -> bool {
        if depth > MAX_NESTING {
            return false;
        }
        let kind = self.kind(ty);
        *kind == TyKind::SelfTy || eval_children(kind).any(|t| self.mentions_self(t, depth + 1))
    }

    /// The id of the built-in type `prim`, if the program has made it.
    pub fn prim_id(&self, prim: Prim) -> Option<TyId> {
        self.ids.get(&TyKind::Prim(prim)).copied()
    }

    /// What `ty` is.
    pub fn kind(&self, ty: TyId) -> &TyKind {
        if ty.0 & VAR_FLAG != 0 {
            return &self.var_kinds[(ty.0 & !VAR_FLAG) as usize];
        }
        &self.kinds[ty.0 as usize]
    }

    /// The type of `expr` in `file`, if a body was checked there.
    pub fn expr_type(&self, file: FileId, expr: ExprId) -> Option<TyId> {
        let ty = *self
            .expr_types
            .get(file.0 as usize)?
            .get(expr.index() as usize)?;
        (ty != TyId::NONE).then_some(ty)
    }

    /// Records the type of `expr` in `file`, which has `exprs` expressions.
    fn set_expr_type(&mut self, file: FileId, exprs: usize, expr: ExprId, ty: TyId) {
        let index = file.0 as usize;
        if self.expr_types.len() <= index {
            self.expr_types.resize(index + 1, Vec::new());
        }
        let types = &mut self.expr_types[index];
        if types.len() < exprs {
            types.resize(exprs, TyId::NONE);
        }
        if let Some(slot) = types.get_mut(expr.index() as usize) {
            *slot = ty;
        }
    }

    /// The id of `kind`, added if new.
    fn intern(&mut self, kind: TyKind) -> TyId {
        if let TyKind::Var(n) = kind {
            while self.var_kinds.len() <= n as usize {
                let next = to_index(self.var_kinds.len());
                self.var_kinds.push(TyKind::Var(next));
            }
            return TyId(VAR_FLAG | n);
        }
        if let Some(&id) = self.ids.get(&kind) {
            return id;
        }
        let id = TyId(to_index(self.kinds.len()));
        let has_var = match &kind {
            TyKind::Var(_) => true,
            other => eval_children(other).into_iter().any(|t| self.has_var(t)),
        };
        self.has_var.push(has_var);
        self.kinds.push(kind.clone());
        self.ids.insert(kind, id);
        id
    }

    /// Every type in the table, in the order made.
    pub fn ids(&self) -> impl Iterator<Item = TyId> + use<> {
        (0..to_index(self.kinds.len())).map(TyId)
    }

    /// True if an inference variable is inside `ty`.
    pub(crate) fn has_var(&self, ty: TyId) -> bool {
        ty.0 & VAR_FLAG != 0 || self.has_var[ty.0 as usize]
    }

    /// What the call `ty` expands to, if it is a call stage 2 expanded.
    pub fn expansion(&self, ty: TyId) -> Option<&Expansion> {
        self.expansions.get(&ty)
    }

    /// True if the body of the type-building `fn` `def` uses its
    /// `index`-th parameter, so a call's argument there is part of the
    /// type. True where that isn't known: a `#[cyallo::runtime]` type, or
    /// a position past what is tracked.
    pub fn body_uses(&self, def: DefId, index: usize) -> bool {
        match (self.uses.get(&def), u32::try_from(index)) {
            (Some(bits), Ok(i)) if i < u64::BITS => bits & (1 << i) != 0,
            _ => true,
        }
    }

    /// The expression and arguments `id` stands for.
    pub fn applied(&self, id: AppliedId) -> &Applied {
        &self.applied[id.0 as usize]
    }

    /// Every [`Applied`] in the table, with its id.
    pub fn all_applied(&self) -> impl Iterator<Item = (AppliedId, &Applied)> {
        (0u32..).zip(&self.applied).map(|(i, a)| (AppliedId(i), a))
    }

    /// The id of `applied`, added if it is new.
    pub(crate) fn intern_applied(&mut self, applied: Applied) -> AppliedId {
        if let Some(&id) = self.applied_ids.get(&applied) {
            return id;
        }
        let id = AppliedId(to_index(self.applied.len()));
        self.applied.push(applied.clone());
        self.applied_ids.insert(applied, id);
        id
    }

    /// `ty`, or the type it names if it is a call that makes no new type:
    /// `MyVec(10)` is `[10]u8` when `MyVec`'s body is `{ [N]u8 }`. Only a
    /// record or enum a call builds is a type of its own, so a call is
    /// never an alias.
    pub fn named(&self, ty: TyId) -> TyId {
        let mut ty = ty;
        for _ in 0..MAX_NESTING {
            match self.expansions.get(&ty) {
                Some(Expansion::Alias(to)) => ty = *to,
                _ => return ty,
            }
        }
        ty
    }

    /// The type written at `ty` in `file`, if stage 1 saw it.
    pub fn of(&self, file: FileId, ty: TypeId) -> Option<TyId> {
        self.written.get(&(file, ty)).copied()
    }
}

/// The text of `span` in `file`.
fn span_text(program: &Program, file: FileId, span: Span) -> String {
    let bytes = program.file(file).source.bytes();
    String::from_utf8_lossy(
        bytes
            .get(span.start as usize..span.end as usize)
            .unwrap_or_default(),
    )
    .into_owned()
}

/// The self types of every `impl` written as a path with no arguments.
fn bare_impl_selves(program: &Program) -> HashSet<(FileId, TypeId)> {
    let mut found = HashSet::default();
    for (index, source) in program.files.iter().enumerate() {
        let file = FileId(to_index(index));
        for item in source.hir.item_ids() {
            let ItemKind::Impl { self_ty, .. } = source.hir.item(item).kind else {
                continue;
            };
            if let TypeKind::Path {
                args: None,
                constraints,
                ..
            } = source.hir.ty(self_ty).kind
                && constraints.is_empty()
            {
                found.insert((file, self_ty));
            }
        }
    }
    found
}

/// The generic parameters of a routine or `impl`.
fn generics_of(hir: &Hir, item: ItemId) -> List<cyallo_hir::hir::GenericParam> {
    match hir.item(item).kind {
        ItemKind::Routine(routine) => routine.generics,
        ItemKind::Impl { generics, .. } => generics,
        _ => List::EMPTY,
    }
}

/// Builds the type table: every type written in every file, then every
/// item's signature.
pub fn build<'a>(
    program: &'a Program,
    scopes: &'a crate::scope::Scopes,
    resolution: &'a Resolution,
    lang: &'a crate::lang::LangItems,
    jumps: &'a crate::flow::Jumps,
    evaluator: Option<&'a mut (dyn comptime::Evaluate + 'static)>,
    errors: &mut impl Extend<AirError>,
) -> TypeTable {
    let mut found = Vec::new();
    let mut builder = Builder {
        program,
        scopes,
        resolution,
        lang,
        jumps,
        evaluator,
        on_demand: None,
        checked: HashSet::default(),
        ready: HashSet::default(),
        var_top: 0,
        evaluating: Vec::new(),
        table: TypeTable::default(),
        errors: &mut found,
        classifying: HashSet::default(),
        values: HashSet::default(),
        primitives: Prim::ALL
            .iter()
            .filter_map(|&p| program.intern(p.name()).map(|sym| (sym, p)))
            .collect(),
        bad_bodies: HashSet::default(),
        prim_ids: HashMap::default(),
        unit_id: TyId(0),
        impls: check::Impls::default(),
        bound_traits: HashMap::default(),
        supertraits: HashMap::default(),
        trait_parts: HashMap::default(),
        trait_calls: HashMap::default(),
        const_values: HashMap::default(),
        written_values: HashMap::default(),
        unexplained: HashSet::default(),
        const_args: Vec::new(),
        param_uses: written::param_uses(program, resolution),
        slots: HashMap::default(),
        anon_checked: HashMap::default(),
        eval_reported: HashSet::default(),
        marker_cache: HashMap::default(),
        marking: check::Marking::default(),
        purity: check::Purity::default(),
        checker_buffers: check::Buffers::default(),
        type_args: Vec::new(),
        bare_impl_selves: bare_impl_selves(program),
        module_map: HashMap::default(),
        file_components: {
            let mut by_file = vec![None; program.files.len()];
            for module in &program.modules {
                if let Some(slot) = by_file.get_mut(module.file.0 as usize)
                    && slot.is_none()
                {
                    *slot = Some(module.component);
                }
            }
            by_file
        },
    };
    builder.table.intern(TyKind::Error);
    builder.unit_id = builder.table.intern(TyKind::Tuple(Arc::from([])));
    for (index, source) in program.files.iter().enumerate() {
        let file = FileId(to_index(index));
        // A type is built after the types inside it, so going backwards
        // meets each call before its arguments, and a path the call took
        // as a value (`N` in `Buf(N)`) is skipped rather than reported.
        for ty in source.hir.type_ids().rev() {
            if !builder.values.contains(&(file, ty)) {
                builder.ty(file, ty);
            }
        }
        fields::unnamed_lifetimes(program, file, builder.errors);
        for item in source.hir.item_ids() {
            let def = DefId { file, item };
            match source.hir.item(item).kind {
                ItemKind::Const { .. } => {
                    builder.const_class(def);
                }
                ItemKind::Routine(_) => builder.routine(def),
                _ => {}
            }
        }
    }
    // Type-building `fn`s that compute, and `const`s of computed types,
    // are checked and run on demand (Q44.8).
    builder.prepare_on_demand();
    builder.expand_all();
    builder.evaluate_consts();
    let cx = check::Context { lang, jumps };
    builder.check_bodies();
    builder.evaluate_values();
    builder.check_impure_calls(&cx);
    builder.check_impl_members(&cx);
    builder.check_markers(&cx);
    builder.record_sized(&cx);
    builder.check_type_args(&cx);
    // Last, so every type checking made is in the table.
    builder.record_const_args();
    builder.record_values();
    let table = builder.table;
    // The sweep runs backwards; report in source order.
    found.sort_by_key(|e| e.place().map(|(file, span)| (file, span.start, span.end)));
    errors.extend(found);
    table
}

/// What a value written in a type fills, which gives the type it is
/// checked as: an array's length is a `usize`, and a value argument has
/// its parameter's type.
#[derive(Clone, Copy, Debug)]
enum Slot {
    /// The length of an array type, `N` in `[N]u8`.
    Length,
    /// The `index`-th argument of the type-building `fn` `def`.
    Arg(DefId, u32),
}

/// What a name in type position can be given.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Wanted {
    Type,
    Value,
    Lifetime,
}

/// A type given to a type-building `fn`'s `const` parameter, to check
/// against the parameter's bound once `impl`s are known (Q42.1).
struct TypeArgUse {
    file: FileId,
    /// The argument.
    span: Span,
    /// The type-building `fn`.
    def: DefId,
    /// Which parameter.
    index: u32,
    ty: TyId,
}

struct Builder<'a> {
    program: &'a Program,
    scopes: &'a crate::scope::Scopes,
    resolution: &'a Resolution,
    lang: &'a crate::lang::LangItems,
    jumps: &'a crate::flow::Jumps,
    /// Runs `const`s as bytecode while checking (Q44), when a higher crate
    /// gives one; without it the HIR evaluator runs everything.
    evaluator: Option<&'a mut (dyn comptime::Evaluate + 'static)>,
    /// What checking one body on demand needs, kept once checking bodies
    /// begins; `None` before, when nothing runs as bytecode yet.
    on_demand: Option<check::OnDemand>,
    /// The routines and `const`s whose bodies are checked.
    checked: HashSet<DefId>,
    /// Those of them checked without an error, whose MIR may be built.
    ready: HashSet<DefId>,
    /// The first inference variable number free: above every variable of
    /// the bodies whose checking is paused (Q44.2).
    var_top: u32,
    /// The `const`s being evaluated, innermost last, to report a cycle.
    evaluating: Vec<DefId>,
    table: TypeTable,
    errors: &'a mut Vec<AirError>,
    /// Every type given to a type-building `fn`, to check its bound.
    type_args: Vec<TypeArgUse>,
    /// The self types of `impl`s written as a bare path: `Pair` in
    /// `impl Copy for Pair {}` names a type-building `fn` alone (Q45.7).
    bare_impl_selves: HashSet<(FileId, TypeId)>,
    /// The `const`s being classified, to catch an alias of itself.
    classifying: HashSet<DefId>,
    /// Paths written where a type could be that a call took as values.
    values: HashSet<(FileId, TypeId)>,
    /// Each built-in type's name, by symbol, so no lookup builds a string.
    primitives: HashMap<Symbol, Prim>,
    /// Type-building `fn`s whose body was reported as giving no type.
    bad_bodies: HashSet<DefId>,
    /// Each built-in type's id, looked up once.
    prim_ids: HashMap<Prim, TyId>,
    /// The id of `()`.
    unit_id: TyId,
    /// Every `impl` (stage 3b).
    impls: check::Impls,
    /// The traits each bound names, worked out once per bound.
    bound_traits: HashMap<TyId, std::rc::Rc<[TyId]>>,
    /// Each trait's supertraits, and theirs, worked out once per trait.
    supertraits: HashMap<TyId, std::rc::Rc<[TyId]>>,
    /// Each trait's members and the traits it requires, read once.
    trait_parts: HashMap<DefId, check::TraitParts>,
    /// What a trait member called with a known `Self` gives, by member,
    /// `Self` and the trait as asked: `None` where no `impl` answers.
    trait_calls: HashMap<(DefId, TyId, TyId), Option<TyId>>,
    /// Each `const` item's value, once evaluated; `None` while it runs or
    /// if it can't be evaluated.
    const_values: HashMap<DefId, Option<Value>>,
    /// Values written as types' arguments and arrays' lengths, where known.
    written_values: HashMap<Written, Option<Value>>,
    /// Those not known with no error saying why, to report.
    unexplained: HashSet<Written>,
    /// The arguments of `const` parameters found while checking, to
    /// evaluate after: the argument, the routine it is written in, and the
    /// parameter's type.
    const_args: Vec<(FileId, ExprId, DefId, TyId)>,
    /// Each use of a routine's parameter in an expression, by file, in
    /// source order: what tells which values written in types compute
    /// from parameters (Q44.10).
    param_uses: HashMap<FileId, Vec<(Span, DefId)>>,
    /// Every value written in a type, with what it fills: what it is
    /// checked against before anything reads its value (Q44.8).
    slots: HashMap<Written, Slot>,
    /// The values written in types checked as anonymous `const`s, and
    /// whether each checked without an error (Q44.8).
    anon_checked: HashMap<Written, bool>,
    /// Where evaluation problems were reported, to report each once.
    eval_reported: HashSet<(FileId, u32, u32)>,
    /// Which types have which markers, for types with no variable.
    marker_cache: HashMap<(TyId, check::Marker), bool>,
    /// The markers being computed, for a type that contains itself.
    marking: check::Marking,
    /// What purity checking keeps between bodies.
    purity: check::Purity,
    /// Working lists that each body's checker borrows.
    checker_buffers: check::Buffers,
    /// The module each item is in, built when first needed.
    module_map: HashMap<DefId, crate::program::ModuleId>,
    /// The component each file belongs to, by file.
    file_components: Vec<Option<crate::program::ComponentId>>,
}

impl<'a> Builder<'a> {
    /// The HIR of `file`, for the program's lifetime rather than this
    /// borrow of the builder, so lists in it can be walked while the
    /// builder is changed.
    fn hir(&self, file: FileId) -> &'a Hir {
        &self.program.file(file).hir
    }

    fn unit(&mut self) -> TyId {
        self.table.intern(TyKind::Tuple(Arc::from([])))
    }

    fn error(&mut self) -> TyId {
        self.table.intern(TyKind::Error)
    }

    /// The type written at `ty` in `file`.
    /// The markers a shape's or enum's header gives up, `: !Plain + !Send`
    /// (Q34.4). Each must name one of [`GivenUp::MARKERS`]'s lang items;
    /// any other type is reported.
    fn given_up(&mut self, file: FileId, markers: List<TypeId>) -> GivenUp {
        let mut given_up = GivenUp::NONE;
        for &marker in self.hir(file).list(markers) {
            let ty = self.ty(file, marker);
            let name = match self.table.kind(ty) {
                TyKind::Named(def) => GivenUp::MARKERS
                    .into_iter()
                    .find(|&name| self.lang.decls.get(name) == Some(def)),
                // Already reported.
                TyKind::Error => continue,
                _ => None,
            };
            match name {
                Some(name) => given_up = given_up.with(name),
                None => self.errors.push(AirError::UnknownMarker {
                    file,
                    span: self.hir(file).ty(marker).span,
                }),
            }
        }
        given_up
    }
}
