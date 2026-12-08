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

/// One field of a structural record type.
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
    /// A record, object or view written inline: structural.
    Shape {
        /// Which kind.
        kind: ShapeKind,
        /// Its fields, in order.
        fields: Arc<[FieldTy]>,
        /// `..` at the end of a `dynamic` view.
        open: bool,
        /// The markers its header gives up: `record: !Plain { .. }`.
        given_up: GivenUp,
    },
    /// An enum written inline, and the markers its header gives up.
    Enum(Arc<[Variant]>, GivenUp),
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

    /// The type written at `ty` in `file`, if stage 1 saw it.
    pub fn of(&self, file: FileId, ty: TypeId) -> Option<TyId> {
        self.written.get(&(file, ty)).copied()
    }

    /// `ty` as Cyallo would write it.
    pub fn display(&self, program: &Program, ty: TyId) -> String {
        let mut out = String::new();
        Show {
            table: self,
            program,
            paths: None,
        }
        .ty(&mut out, ty);
        out
    }

    /// [`Self::display`], with every item's full path.
    pub(crate) fn display_qualified(
        &self,
        program: &Program,
        resolution: &Resolution,
        ty: TyId,
    ) -> String {
        let mut out = String::new();
        Show {
            table: self,
            program,
            paths: Some(resolution),
        }
        .ty(&mut out, ty);
        out
    }

    /// The signature of the routine `def` as Cyallo would write it, from
    /// the brackets on: `['a, T: Ord](x: &'a T) -> T`.
    pub fn display_routine(&self, program: &Program, sig: &RoutineSig) -> String {
        let show = Show {
            table: self,
            program,
            paths: None,
        };
        let mut out = String::new();
        if !sig.generics.is_empty() {
            out.push('[');
            for (i, generic) in sig.generics.iter().enumerate() {
                if i > 0 {
                    out.push_str(", ");
                }
                match generic {
                    GenericSig::Type { name, bound, .. } => {
                        out.push_str(&program.name(*name));
                        if let Some(bound) = bound {
                            out.push_str(": ");
                            show.ty(&mut out, *bound);
                        }
                    }
                    GenericSig::Lifetime { name, outlives } => {
                        out.push_str(&program.name(*name));
                        for (j, other) in outlives.iter().enumerate() {
                            out.push_str(if j == 0 { ": " } else { " + " });
                            out.push_str(&program.name(*other));
                        }
                    }
                }
            }
            out.push(']');
        }
        out.push('(');
        for (i, param) in sig.params.iter().enumerate() {
            if i > 0 {
                out.push_str(", ");
            }
            match param {
                ParamSig::Value(ty) | ParamSig::SelfTyped(ty) => show.ty(&mut out, *ty),
                ParamSig::Const { name, ty, .. } => {
                    out.push_str("const ");
                    out.push_str(&program.name(*name));
                    out.push_str(": ");
                    show.ty(&mut out, *ty);
                }
                ParamSig::SelfShort(mode) => out.push_str(match mode {
                    SelfMode::Value => "self",
                    SelfMode::Ref => "&self",
                    SelfMode::RefMut => "&mut self",
                }),
                ParamSig::Lifetime(name) => out.push_str(&program.name(*name)),
            }
        }
        out.push_str(") -> ");
        show.ty(&mut out, sig.ret);
        out
    }
}

/// Writes types as Cyallo would.
struct Show<'a> {
    table: &'a TypeTable,
    program: &'a Program,
    /// Where items are, to write their full paths.
    paths: Option<&'a Resolution>,
}

impl Show<'_> {
    fn ty(&self, out: &mut String, ty: TyId) {
        match self.table.kind(ty) {
            TyKind::Error => out.push_str("{error}"),
            TyKind::Prim(p) => out.push_str(p.name()),
            TyKind::Tuple(items) => {
                out.push('(');
                self.list(out, items, ", ");
                if items.len() == 1 {
                    out.push(',');
                }
                out.push(')');
            }
            TyKind::Array { elem, len } => {
                out.push('[');
                self.written(out, *len);
                out.push(']');
                self.ty(out, *elem);
            }
            TyKind::Slice(elem) => {
                out.push_str("[]");
                self.ty(out, *elem);
            }
            TyKind::Ref {
                region,
                mutable,
                inner,
            } => {
                out.push('&');
                match region {
                    Region::Named(name) => {
                        out.push_str(&self.program.name(*name));
                        out.push(' ');
                    }
                    Region::Anonymous => out.push_str("'_ "),
                    Region::Elided => {}
                }
                if *mutable {
                    out.push_str("mut ");
                }
                self.ty(out, *inner);
            }
            TyKind::Pointer { kind, inner } => {
                out.push_str(match kind {
                    PointerKind::Gc => "gc ",
                    PointerKind::Rc => "rc ",
                    PointerKind::WeakGc => "weak gc ",
                    PointerKind::WeakRc => "weak rc ",
                    PointerKind::PinnedGc => "pinned gc ",
                    PointerKind::IndirectGc => "indirect gc ",
                    PointerKind::FrozenGc => "frozen gc ",
                });
                self.ty(out, *inner);
            }
            TyKind::Named(def) | TyKind::Const(def) => out.push_str(&self.def_name(*def)),
            TyKind::Apply { def, args } => {
                out.push_str(&self.def_name(*def));
                out.push('(');
                for (i, arg) in args.iter().enumerate() {
                    if i > 0 {
                        out.push_str(", ");
                    }
                    match arg {
                        TyArg::Ty(ty) => self.ty(out, *ty),
                        TyArg::Value(written) => self.written(out, *written),
                        TyArg::Region(region) => out.push_str(&match region {
                            Region::Named(name) => self.program.name(*name),
                            Region::Anonymous | Region::Elided => "'_".to_owned(),
                        }),
                    }
                }
                out.push(')');
            }
            TyKind::Param { def, index } => out.push_str(&self.generic_name(*def, *index)),
            TyKind::ConstParam { def, index } => out.push_str(&self.param_name(*def, *index)),
            TyKind::SelfTy => out.push_str("Self"),
            TyKind::Deferred(file, ty) => out.push_str(&self.text(*file, *ty)),
            TyKind::Inline(file, ty) => out.push_str(&self.text(*file, *ty)),
            TyKind::Constrained { base, constraints } => {
                self.ty(out, *base);
                out.push('[');
                for (i, (name, ty)) in constraints.iter().enumerate() {
                    if i > 0 {
                        out.push_str(", ");
                    }
                    out.push_str(&self.program.name(*name));
                    out.push_str(" = ");
                    self.ty(out, *ty);
                }
                out.push(']');
            }
            TyKind::Shape {
                kind,
                fields,
                open,
                given_up,
            } => {
                out.push_str(match kind {
                    ShapeKind::Record => "record",
                    ShapeKind::Object => "object",
                    ShapeKind::Dynamic => "dynamic",
                });
                given_up_header(out, *given_up);
                out.push_str(" {");
                for (i, field) in fields.iter().enumerate() {
                    out.push_str(if i == 0 { " " } else { ", " });
                    out.push_str(&self.program.name(field.name));
                    if field.optional {
                        out.push('?');
                    }
                    out.push_str(": ");
                    self.ty(out, field.ty);
                }
                if *open {
                    out.push_str(if fields.is_empty() { " .." } else { ", .." });
                }
                out.push_str(" }");
            }
            TyKind::Enum(variants, given_up) => {
                out.push_str("enum");
                given_up_header(out, *given_up);
                out.push_str(" {");
                for (i, (name, payload)) in variants.iter().enumerate() {
                    out.push_str(if i == 0 { " " } else { ", " });
                    out.push_str(&self.program.name(*name));
                    if let Some(payload) = payload {
                        out.push_str(": ");
                        self.ty(out, *payload);
                    }
                }
                out.push_str(" }");
            }
            TyKind::Dyn(bounds) => {
                out.push_str("dyn ");
                self.list(out, bounds, " + ");
            }
            TyKind::Bounds(bounds) => self.list(out, bounds, " + "),
            TyKind::Maybe(inner) => {
                out.push('?');
                self.ty(out, *inner);
            }
            TyKind::Var(_) | TyKind::Unknown => out.push('_'),
            TyKind::Literal(LitTy::Int) => out.push_str("{integer}"),
            TyKind::Literal(LitTy::Float) => out.push_str("{float}"),
            TyKind::Routine { kind, params, ret } => {
                out.push_str(match kind {
                    RoutineKind::Fn => "fn(",
                    RoutineKind::Proc => "proc(",
                    RoutineKind::UnsafeProc => "unsafe proc(",
                });
                self.list(out, params, ", ");
                out.push_str(") -> ");
                self.ty(out, *ret);
            }
        }
    }

    fn list(&self, out: &mut String, items: &[TyId], sep: &str) {
        for (i, &item) in items.iter().enumerate() {
            if i > 0 {
                out.push_str(sep);
            }
            self.ty(out, item);
        }
    }

    fn written(&self, out: &mut String, written: Written) {
        let (file, span) = match written {
            Written::Expr(file, expr) => (file, self.program.file(file).hir.expr(expr).span),
            Written::Path(file, ty) => (file, self.program.file(file).hir.ty(ty).span),
            Written::Count(n) => {
                out.push_str(&n.to_string());
                return;
            }
        };
        out.push_str(&span_text(self.program, file, span));
    }

    fn text(&self, file: FileId, ty: TypeId) -> String {
        span_text(self.program, file, self.program.file(file).hir.ty(ty).span)
    }

    fn def_name(&self, def: DefId) -> String {
        if let Some(resolution) = self.paths {
            return crate::paths::item_path(self.program, resolution, def);
        }
        let hir = &self.program.file(def.file).hir;
        crate::resolve::item_name(hir, def.item)
            .map_or_else(|| "?".to_owned(), |(name, _)| self.program.name(name))
    }

    fn generic_name(&self, def: DefId, index: u32) -> String {
        let hir = &self.program.file(def.file).hir;
        let generics = generics_of(hir, def.item);
        match hir.list(generics).get(index as usize).map(|g| g.kind) {
            Some(GenericParamKind::Type { name, .. }) => self.program.name(name.name),
            _ => "?".to_owned(),
        }
    }

    fn param_name(&self, def: DefId, index: u32) -> String {
        let hir = &self.program.file(def.file).hir;
        match hir.item(def.item).kind {
            ItemKind::Routine(routine) => match hir.list(routine.params).get(index as usize) {
                Some(param) => match param.kind {
                    ParamKind::Const { name, .. } => self.program.name(name.name),
                    _ => "?".to_owned(),
                },
                None => "?".to_owned(),
            },
            _ => "?".to_owned(),
        }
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
        trait_calls: HashMap::default(),
        const_values: HashMap::default(),
        written_values: HashMap::default(),
        unexplained: HashSet::default(),
        const_args: Vec::new(),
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
    /// The expressions written in types checked as anonymous `const`s, and
    /// whether each checked without an error (Q44.8).
    anon_checked: HashMap<(FileId, ExprId), bool>,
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

    fn ty(&mut self, file: FileId, ty: TypeId) -> TyId {
        if let Some(found) = self.table.of(file, ty) {
            return found;
        }
        let kind = self.ty_kind(file, ty);
        let id = match kind {
            Some(kind) => self.table.intern(kind),
            None => self.error(),
        };
        self.table.written.insert((file, ty), id);
        id
    }

    fn types(&mut self, file: FileId, list: List<TypeId>) -> Arc<[TyId]> {
        let ids = self.hir(file).list(list);
        ids.iter().map(|&t| self.ty(file, t)).collect()
    }

    fn opt_ty(&mut self, file: FileId, ty: Option<TypeId>) -> TyId {
        match ty {
            Some(ty) => self.ty(file, ty),
            None => self.unit(),
        }
    }

    fn ty_kind(&mut self, file: FileId, id: TypeId) -> Option<TyKind> {
        let ty = *self.hir(file).ty(id);
        let kind = match ty.kind {
            TypeKind::Error => return None,
            TypeKind::Path {
                args, constraints, ..
            } => {
                let base = self.path_type(file, id, args, ty.span)?;
                let constraints = self.hir(file).list(constraints);
                if constraints.is_empty() {
                    return Some(base);
                }
                let base = self.table.intern(base);
                let constraints = constraints
                    .iter()
                    .map(|c| (c.name.name, self.ty(file, c.ty)))
                    .collect();
                TyKind::Constrained { base, constraints }
            }
            TypeKind::Paren(inner) => {
                let inner = self.ty(file, inner);
                return Some(self.table.kind(inner).clone());
            }
            TypeKind::Tuple(items) => TyKind::Tuple(self.types(file, items)),
            TypeKind::Array { elem, len } => TyKind::Array {
                elem: self.ty(file, elem),
                len: Written::Expr(file, len),
            },
            TypeKind::Slice(elem) => TyKind::Slice(self.ty(file, elem)),
            TypeKind::Ref {
                lifetime,
                mutable,
                inner,
            } => TyKind::Ref {
                region: lifetime.map_or(Region::Elided, |l| self.region(file, l.span)),
                mutable,
                inner: self.ty(file, inner),
            },
            TypeKind::Pointer { kind, inner } => TyKind::Pointer {
                kind,
                inner: self.ty(file, inner),
            },
            TypeKind::Dyn(inner) => {
                let inner = self.ty(file, inner);
                match self.table.kind(inner).clone() {
                    TyKind::Bounds(bounds) => TyKind::Dyn(bounds),
                    _ => TyKind::Dyn(Arc::from([inner])),
                }
            }
            TypeKind::Bounds(list) => TyKind::Bounds(self.types(file, list)),
            TypeKind::Maybe(inner) => TyKind::Maybe(self.ty(file, inner)),
            TypeKind::Shape {
                kind,
                gives_up,
                fields,
                open,
                ..
            } => {
                let given_up = self.given_up(file, gives_up);
                let fields = self.hir(file).list(fields);
                TyKind::Shape {
                    kind,
                    given_up,
                    fields: fields
                        .iter()
                        .map(|f| FieldTy {
                            name: f.name.name,
                            ty: self.ty(file, f.ty),
                            optional: f.optional,
                        })
                        .collect(),
                    open,
                }
            }
            TypeKind::Enum {
                gives_up, variants, ..
            } => {
                let given_up = self.given_up(file, gives_up);
                let variants = self.hir(file).list(variants);
                TyKind::Enum(
                    variants
                        .iter()
                        .map(|v| (v.name.name, v.payload.map(|p| self.ty(file, p))))
                        .collect(),
                    given_up,
                )
            }
            TypeKind::Trait { supertraits, .. } => {
                self.types(file, supertraits);
                TyKind::Inline(file, id)
            }
            TypeKind::World(_) => TyKind::Inline(file, id),
            TypeKind::Routine { kind, params, ret } => TyKind::Routine {
                kind,
                params: self.types(file, params),
                ret: self.opt_ty(file, ret),
            },
        };
        Some(kind)
    }

    fn region(&mut self, file: FileId, span: Span) -> Region {
        let text = span_text(self.program, file, span);
        if text == "'_" {
            return Region::Anonymous;
        }
        match self.program.intern(&text) {
            Some(name) => Region::Named(name),
            None => Region::Anonymous,
        }
    }

    /// A path type, `a::B` or `List(i32)`, at `id`. `None` if it names no
    /// type, which is reported.
    fn path_type(
        &mut self,
        file: FileId,
        id: TypeId,
        args: Option<List<ConstArg>>,
        span: Span,
    ) -> Option<TyKind> {
        // Unresolved names were reported by name resolution.
        let res = *self.resolution.types.get(&(file, id))?;
        let kind = match res {
            Res::Primitive(name) => TyKind::Prim(self.primitives.get(&name).copied()?),
            Res::Def(def) => match self.hir(def.file).item(def.item).kind {
                ItemKind::Const { .. } => match self.const_class(def) {
                    ConstClass::Nominal(_) => TyKind::Named(def),
                    ConstClass::Alias(ty) => self.table.kind(ty).clone(),
                    ConstClass::Computed => TyKind::Const(def),
                    ConstClass::Value => return self.not_a_type(file, span),
                },
                // `impl Copy for Pair {}`: the `fn` alone, every instance.
                // Any other `impl` naming it so is reported with markers.
                ItemKind::Routine(_)
                    if args.is_none()
                        && self.bare_impl_selves.contains(&(file, id))
                        && self.builds_type(def) =>
                {
                    TyKind::Named(def)
                }
                ItemKind::Routine(_) if self.builds_type(def) => {
                    let args = self.args(file, def, args, span);
                    return Some(TyKind::Apply {
                        def,
                        args: args.into(),
                    });
                }
                _ => return self.not_a_type(file, span),
            },
            Res::Local(Local::GenericParam { def, index }) => {
                if !self.generic_is_type(def, index) {
                    return self.not_a_type(file, span);
                }
                TyKind::Param { def, index }
            }
            Res::Local(Local::ConstParam { def, index }) => {
                if !self.const_param_is_type(def, index) {
                    return self.not_a_type(file, span);
                }
                TyKind::ConstParam { def, index }
            }
            Res::SelfType => TyKind::SelfTy,
            Res::Deferred { .. } => TyKind::Deferred(file, id),
            // Desugared code names lang items; no type does.
            Res::Lang(_) => return None,
            Res::Local(Local::Binding { .. })
            | Res::SelfValue
            | Res::Variant { .. }
            | Res::Module(_)
            | Res::Component(_) => return self.not_a_type(file, span),
        };
        if args.is_some() {
            self.errors
                .extend([AirError::ArgumentsOnType { file, span }]);
        }
        Some(kind)
    }

    fn not_a_type(&mut self, file: FileId, span: Span) -> Option<TyKind> {
        self.errors.extend([AirError::NotAType { file, span }]);
        None
    }

    /// The arguments of a call of the type-building routine `def`,
    /// checked against its parameters.
    fn args(
        &mut self,
        file: FileId,
        def: DefId,
        args: Option<List<ConstArg>>,
        span: Span,
    ) -> Vec<TyArg> {
        let wanted = self.wanted(def);
        let args = args.map(|a| self.hir(file).list(a)).unwrap_or_default();
        if args.len() != wanted.len() {
            self.errors.extend([AirError::TypeArgumentCount {
                file,
                span,
                expected: to_index(wanted.len()),
                found: to_index(args.len()),
            }]);
        }
        args.iter()
            .enumerate()
            .map(|(i, &arg)| {
                let want = wanted.get(i).copied();
                self.arg(file, (def, to_index(i)), arg, want)
            })
            .collect()
    }

    /// Argument `param` of a type-building call, as written.
    fn arg(
        &mut self,
        file: FileId,
        param: (DefId, u32),
        arg: ConstArg,
        want: Option<Wanted>,
    ) -> TyArg {
        let found = match arg {
            ConstArg::Lifetime(lifetime) => {
                let region = self.region(file, lifetime.span);
                (Wanted::Lifetime, TyArg::Region(region), lifetime.span)
            }
            ConstArg::Expr(expr) => (
                Wanted::Value,
                TyArg::Value(Written::Expr(file, expr)),
                self.hir(file).expr(expr).span,
            ),
            ConstArg::Type(ty) => {
                let span = self.hir(file).ty(ty).span;
                // A path may name a value, as `N` in `Buf(N)` does.
                if want == Some(Wanted::Value) && self.names_value(file, ty) {
                    self.values.insert((file, ty));
                    (Wanted::Value, TyArg::Value(Written::Path(file, ty)), span)
                } else {
                    (Wanted::Type, TyArg::Ty(self.ty(file, ty)), span)
                }
            }
        };
        let (kind, arg, span) = found;
        if let (Some(Wanted::Type), TyArg::Ty(ty)) = (want, &arg) {
            let (def, index) = param;
            self.type_args.push(TypeArgUse {
                file,
                span,
                def,
                index,
                ty: *ty,
            });
        }
        if let Some(want) = want
            && want != kind
        {
            self.errors.extend([AirError::TypeArgumentKind {
                file,
                span,
                expected: match want {
                    Wanted::Type => ArgKind::Type,
                    Wanted::Value => ArgKind::Value,
                    Wanted::Lifetime => ArgKind::Lifetime,
                },
            }]);
        }
        arg
    }

    /// True if the path type `ty` names a value rather than a type: a
    /// value `const`, or a parameter that stands for a value.
    fn names_value(&mut self, file: FileId, ty: TypeId) -> bool {
        match self.resolution.types.get(&(file, ty)).copied() {
            Some(Res::Def(def)) => {
                matches!(
                    self.hir(def.file).item(def.item).kind,
                    ItemKind::Const { .. }
                ) && self.const_class(def) == ConstClass::Value
            }
            Some(Res::Local(Local::GenericParam { def, index })) => {
                !self.generic_is_type(def, index)
            }
            Some(Res::Local(Local::ConstParam { def, index })) => {
                !self.const_param_is_type(def, index)
            }
            Some(Res::Local(Local::Binding { .. })) => true,
            // An enum's variant, as `Mode::Fast` in `T(Mode::Fast)`.
            Some(Res::Variant { .. }) => true,
            _ => false,
        }
    }

    /// What each parameter of the type-building routine `def` takes.
    fn wanted(&mut self, def: DefId) -> Vec<Wanted> {
        let ItemKind::Routine(routine) = self.hir(def.file).item(def.item).kind else {
            return Vec::new();
        };
        let params = self.hir(def.file).list(routine.params);
        params
            .iter()
            .enumerate()
            .filter_map(|(i, param)| match param.kind {
                ParamKind::Lifetime(_) => Some(Wanted::Lifetime),
                ParamKind::Const { .. } => Some(if self.const_param_is_type(def, to_index(i)) {
                    Wanted::Type
                } else {
                    Wanted::Value
                }),
                ParamKind::Value { .. } => Some(Wanted::Value),
                ParamKind::SelfShort(_) | ParamKind::SelfTyped(_) => None,
            })
            .collect()
    }

    /// True if the routine `def` is a type-building `fn`: it returns
    /// `type` from `const` parameters only, so a call of it is a type,
    /// known by the `fn` and its arguments (Q26). One that takes a type as
    /// an ordinary parameter, `fn without(t: type, m: constraint) -> type`,
    /// is a routine on type values instead: a call of it runs.
    fn builds_type(&self, def: DefId) -> bool {
        let hir = self.hir(def.file);
        let ItemKind::Routine(routine) = hir.item(def.item).kind else {
            return false;
        };
        let consts_only = hir
            .list(routine.params)
            .iter()
            .all(|p| matches!(p.kind, ParamKind::Const { .. } | ParamKind::Lifetime(_)));
        consts_only
            && routine.ret.is_some_and(|ret| {
                self.is_type_type(def.file, ret) || self.is_prim(def.file, ret, Prim::Constraint)
            })
    }

    /// True if `ty` is the path naming the primitive `prim`.
    fn is_prim(&self, file: FileId, ty: TypeId, prim: Prim) -> bool {
        matches!(
            self.resolution.types.get(&(file, ty)),
            Some(&Res::Primitive(name)) if self.primitives.get(&name) == Some(&prim)
        )
    }

    /// True if `ty` is the path `type`.
    fn is_type_type(&self, file: FileId, ty: TypeId) -> bool {
        matches!(
            self.resolution.types.get(&(file, ty)),
            Some(&Res::Primitive(name)) if self.primitives.get(&name) == Some(&Prim::Type)
        )
    }

    /// True if a parameter whose type or bound is `ty` stands for a type:
    /// `type`, a trait, a type-building call that gives a trait, or several
    /// bounds. Anything else, such as `usize`, makes it a value.
    fn ranges_over_types(&mut self, file: FileId, ty: TypeId) -> bool {
        match self.hir(file).ty(ty).kind {
            TypeKind::Bounds(_) | TypeKind::Maybe(_) => true,
            TypeKind::Paren(inner) => self.ranges_over_types(file, inner),
            TypeKind::Path { .. } => match self.resolution.types.get(&(file, ty)).copied() {
                Some(Res::Primitive(name)) => self.primitives.get(&name) == Some(&Prim::Type),
                Some(Res::Def(def)) => match self.hir(def.file).item(def.item).kind {
                    // A trait, or a `constraint` naming bounds (Q42.2).
                    ItemKind::Const { ty, .. } => {
                        self.const_class(def) == ConstClass::Nominal(NominalKind::Trait)
                            || ty.is_some_and(|t| self.is_prim(def.file, t, Prim::Constraint))
                    }
                    ItemKind::Routine(routine) => {
                        routine
                            .ret
                            .is_some_and(|r| self.is_prim(def.file, r, Prim::Constraint))
                            || self.builds_type(def) && self.tail_is_trait(def.file, routine.body)
                    }
                    _ => false,
                },
                _ => false,
            },
            _ => false,
        }
    }

    /// True if a type-building routine's body ends with a type that isn't
    /// a trait: a record, object, view, enum or world.
    fn tail_is_type(&self, file: FileId, body: Option<ExprId>) -> bool {
        let hir = self.hir(file);
        let Some(body) = body else { return false };
        let ExprKind::Block {
            tail: Some(tail), ..
        } = hir.expr(body).kind
        else {
            return false;
        };
        matches!(hir.expr(tail).kind, ExprKind::Type(t)
            if matches!(hir.ty(t).kind, TypeKind::Shape { .. } | TypeKind::Enum { .. } | TypeKind::World(_)))
    }

    /// True if a type-building routine's body ends with a trait.
    fn tail_is_trait(&self, file: FileId, body: Option<ExprId>) -> bool {
        let hir = self.hir(file);
        let Some(body) = body else { return false };
        let ExprKind::Block {
            tail: Some(tail), ..
        } = hir.expr(body).kind
        else {
            return false;
        };
        matches!(hir.expr(tail).kind, ExprKind::Type(t)
            if matches!(hir.ty(t).kind, TypeKind::Trait { .. }))
    }

    fn generic_is_type(&mut self, def: DefId, index: u32) -> bool {
        let generics = generics_of(self.hir(def.file), def.item);
        match self
            .hir(def.file)
            .list(generics)
            .get(index as usize)
            .map(|g| g.kind)
        {
            Some(GenericParamKind::Type { bound: None, .. }) => true,
            Some(GenericParamKind::Type {
                bound: Some(bound), ..
            }) => self.ranges_over_types(def.file, bound),
            _ => false,
        }
    }

    fn const_param_is_type(&mut self, def: DefId, index: u32) -> bool {
        let ItemKind::Routine(routine) = self.hir(def.file).item(def.item).kind else {
            return false;
        };
        match self
            .hir(def.file)
            .list(routine.params)
            .get(index as usize)
            .map(|p| p.kind)
        {
            Some(ParamKind::Const { ty, .. }) => self.ranges_over_types(def.file, ty),
            _ => false,
        }
    }

    /// What the `const` item `def` is.
    fn const_class(&mut self, def: DefId) -> ConstClass {
        if let Some(class) = self.table.consts.get(&def) {
            return class.clone();
        }
        let ItemKind::Const { name, ty, value } = self.hir(def.file).item(def.item).kind else {
            return ConstClass::Value;
        };
        if !self.classifying.insert(def) {
            self.errors.extend([AirError::TypeAliasCycle {
                file: def.file,
                span: name.span,
            }]);
            let error = self.error();
            self.table.consts.insert(def, ConstClass::Alias(error));
            return ConstClass::Alias(error);
        }
        let declared_type = ty.is_some_and(|t| self.is_type_type(def.file, t));
        let class = match value.and_then(|v| self.value_type(def.file, v)) {
            Some(class) => class,
            None if declared_type => ConstClass::Computed,
            None => ConstClass::Value,
        };
        self.classifying.remove(&def);
        // An alias of itself already stored its error.
        self.table
            .consts
            .entry(def)
            .or_insert_with(|| class.clone());
        self.table.consts[&def].clone()
    }

    /// What a `const`'s value is as a type, if it is one stage 1 can see.
    fn value_type(&mut self, file: FileId, value: ExprId) -> Option<ConstClass> {
        let expr = *self.hir(file).expr(value);
        match expr.kind {
            ExprKind::Type(ty) => Some(match self.hir(file).ty(ty).kind {
                TypeKind::Shape { kind, .. } => ConstClass::Nominal(match kind {
                    ShapeKind::Record => NominalKind::Record,
                    ShapeKind::Object => NominalKind::Object,
                    ShapeKind::Dynamic => NominalKind::Dynamic,
                }),
                TypeKind::Enum { .. } => ConstClass::Nominal(NominalKind::Enum),
                TypeKind::Trait { .. } => ConstClass::Nominal(NominalKind::Trait),
                TypeKind::World(_) => ConstClass::Nominal(NominalKind::World),
                _ => ConstClass::Alias(self.ty(file, ty)),
            }),
            ExprKind::Path(_)
            | ExprKind::Call { .. }
            | ExprKind::Tuple(_)
            | ExprKind::Unary { .. } => self.expr_type(file, value).map(ConstClass::Alias),
            _ => None,
        }
    }

    /// An expression that is a type, `f64` or `List(i32)`, as a type.
    fn expr_type(&mut self, file: FileId, expr: ExprId) -> Option<TyId> {
        let node = *self.hir(file).expr(expr);
        match node.kind {
            ExprKind::Type(ty) => Some(self.ty(file, ty)),
            // `&T` and `&mut T` of a type are reference types (S38).
            ExprKind::Unary {
                op: op @ (cyallo_hir::hir::UnaryOp::Ref | cyallo_hir::hir::UnaryOp::RefMut),
                operand,
            } => {
                let inner = self.expr_type(file, operand)?;
                Some(self.table.intern(TyKind::Ref {
                    region: Region::Elided,
                    mutable: op == cyallo_hir::hir::UnaryOp::RefMut,
                    inner,
                }))
            }
            ExprKind::Path(_) => {
                let res = *self.resolution.exprs.get(&(file, expr))?;
                let kind = match res {
                    Res::Primitive(name) => TyKind::Prim(self.primitives.get(&name).copied()?),
                    Res::Def(def) => match self.hir(def.file).item(def.item).kind {
                        ItemKind::Const { .. } => match self.const_class(def) {
                            ConstClass::Nominal(_) => TyKind::Named(def),
                            ConstClass::Alias(ty) => return Some(ty),
                            ConstClass::Computed => TyKind::Const(def),
                            ConstClass::Value => return None,
                        },
                        _ => return None,
                    },
                    // A parameter that stands for a type, as `T` in a
                    // type-building `fn`'s body `{ T }`.
                    Res::Local(Local::ConstParam { def, index })
                        if self.const_param_is_type(def, index) =>
                    {
                        TyKind::ConstParam { def, index }
                    }
                    Res::Local(Local::GenericParam { def, index })
                        if self.generic_is_type(def, index) =>
                    {
                        TyKind::Param { def, index }
                    }
                    _ => return None,
                };
                Some(self.table.intern(kind))
            }
            // `(i32, i32)`: a tuple of types, or `()`.
            ExprKind::Tuple(items) => {
                let items = self.hir(file).list(items);
                let items = items
                    .iter()
                    .map(|&item| self.expr_type(file, item))
                    .collect::<Option<Arc<[_]>>>()?;
                Some(self.table.intern(TyKind::Tuple(items)))
            }
            ExprKind::Call { callee, args } => {
                let Some(&Res::Def(def)) = self.resolution.exprs.get(&(file, callee)) else {
                    return None;
                };
                if !self.builds_type(def) {
                    return None;
                }
                let wanted = self.wanted(def);
                let args = self.hir(file).list(args);
                let args = args
                    .iter()
                    .enumerate()
                    .map(|(i, &arg)| match wanted.get(i) {
                        Some(Wanted::Type) => match self.expr_type(file, arg) {
                            Some(ty) => TyArg::Ty(ty),
                            None => TyArg::Value(Written::Expr(file, arg)),
                        },
                        _ => TyArg::Value(Written::Expr(file, arg)),
                    })
                    .collect();
                Some(self.table.intern(TyKind::Apply { def, args }))
            }
            _ => None,
        }
    }

    /// Builds the signature of the routine `def`.
    fn routine(&mut self, def: DefId) {
        let ItemKind::Routine(routine) = self.hir(def.file).item(def.item).kind else {
            return;
        };
        let file = def.file;
        // A `fn` that builds a trait returns `constraint`, and one that
        // builds any other type returns `type` (Q42.2).
        if let Some(ret) = routine.ret
            && routine.body.is_some()
            && self.builds_type(def)
        {
            let says_constraint = self.is_prim(file, ret, Prim::Constraint);
            let builds_trait = self.tail_is_trait(file, routine.body);
            if says_constraint != builds_trait
                && (builds_trait || self.tail_is_type(file, routine.body))
            {
                self.errors.extend([AirError::BuildsOtherKind {
                    file,
                    span: self.hir(file).ty(ret).span,
                    trait_built: builds_trait,
                }]);
            }
        }
        let generics = self.hir(file).list(routine.generics);
        let generics = generics
            .iter()
            .enumerate()
            .map(|(i, g)| match g.kind {
                GenericParamKind::Type { name, bound } => GenericSig::Type {
                    name: name.name,
                    bound: bound.map(|b| self.ty(file, b)),
                    is_type: self.generic_is_type(def, to_index(i)),
                },
                GenericParamKind::Lifetime { lifetime, outlives } => {
                    let outlives = self.hir(file).list(outlives);
                    GenericSig::Lifetime {
                        name: self.region_name(file, lifetime.span),
                        outlives: outlives
                            .iter()
                            .map(|l| self.region_name(file, l.span))
                            .collect(),
                    }
                }
            })
            .collect();
        let params = self.hir(file).list(routine.params);
        let params = params
            .iter()
            .enumerate()
            .map(|(i, p)| match p.kind {
                ParamKind::Value { ty, .. } => ParamSig::Value(self.ty(file, ty)),
                ParamKind::Const { name, ty } => ParamSig::Const {
                    name: name.name,
                    ty: self.ty(file, ty),
                    is_type: self.const_param_is_type(def, to_index(i)),
                },
                ParamKind::SelfShort(mode) => ParamSig::SelfShort(mode),
                ParamKind::SelfTyped(ty) => ParamSig::SelfTyped(self.ty(file, ty)),
                ParamKind::Lifetime(lifetime) => {
                    ParamSig::Lifetime(self.region_name(file, lifetime.span))
                }
            })
            .collect();
        let ret = self.opt_ty(file, routine.ret);
        let sig = RoutineSig {
            kind: routine.kind,
            generics,
            params,
            ret,
            builds_type: self.builds_type(def),
        };
        self.table.routines.insert(def, sig);
    }

    /// A lifetime's name, quote included.
    fn region_name(&mut self, file: FileId, span: Span) -> Symbol {
        let text = span_text(self.program, file, span);
        self.program
            .intern(&text)
            .unwrap_or_else(|| self.program.intern("'_").unwrap_or(Symbol(0)))
    }
}
