//! Stage 3a: checking bodies (Q26.2), without traits yet.
//!
//! Each routine body and `const` value is inferred as Rust does: types
//! flow down from what is expected (a parameter, an annotation, a return
//! type) and up from what is written, through inference variables that
//! unification binds. Literals are Zig-style (Q26.3): an integer literal
//! fits any numeric type its value fits, a float literal any float type,
//! and a string literal becomes `&utf8` or `&utf16`, `&utf8` when nothing
//! says.
//!
//! Checked here: literals, locals and parameters, `let`, blocks, `if`,
//! `match` with the patterns that need no traits, loops and the jumps out of
//! them, `return`, calls of known routines (generic ones instantiated
//! afresh at each use), tuples, arrays, fields of records and tuples,
//! references, `gc` and `rc` allocation, casts, assignment, and operators
//! on primitive types.
//!
//! Method calls, operators and indexing through traits, closures, and the
//! trait members `for` and `?` desugar to are checked too. A question about
//! a type not known yet waits for it; one that holds a problem already
//! reported, or that only evaluation tells, is left alone.

use super::eval::{TypeFold, fold_kind};
use crate::types::Value;
use crate::types::comptime::ArgValue;
use cyallo_hir::LangDecl;
use cyallo_hir::hir::{
    BinaryOp, BindingName, CastKind, ExprKind, FieldName, ItemKind, LitKind, ParamKind, PatKind,
    PathRef, PointerKind, RoutineKind, SelfMode, StmtKind, UnaryOp,
};
use cyallo_hir::{ExprId, Operator, PatId};
use cyallo_lexer::number::{IntLiteral, split_suffix};
use cyallo_lexer::{Span, Symbol};
use dashu_int::IBig;
use rustc_hash::{FxHashMap as HashMap, FxHashSet as HashSet};
use std::sync::Arc;

use super::{
    Builder, ConstClass, Expansion, FieldTy, LitTy, ParamSig, Region, TyArg, TyId, TyKind, Written,
};
use crate::error::AirError;
use crate::flow::Jumps;
use crate::lang::{LangItems, LangTarget};
use crate::prim::Prim;
use crate::program::FileId;
use crate::res::{DefId, Local, Res};

mod assign;
mod body;
mod call;
mod expr;
mod field;
mod frozen;
mod gc_ref;
mod hidden;
mod init;
mod known;
mod marker;
mod obligation;
mod operator;
mod path;
mod pattern;
mod plain_gc;
mod purity;
mod trait_object;
mod traits;
mod unify;
mod view;
mod written_place;
pub(super) use marker::{Marker, Marking};
pub(super) use purity::Purity;

pub(super) use traits::{Impls, Selected, TraitParts};

/// What kind of value an inference variable may become.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum VarKind {
    /// Anything.
    Any,
    /// A numeric type: an integer literal.
    Int,
    /// A float type: a float literal.
    Float,
    /// `&utf8` or `&utf16`: a string literal.
    Str,
}

/// One inference variable.
#[derive(Clone, Copy, Debug)]
struct Var {
    kind: VarKind,
    bound: Option<TyId>,
}

/// What a loop gives, from the `break`s that leave it.
#[derive(Clone, Copy, Debug)]
struct LoopTy {
    ty: TyId,
    left: bool,
    /// A `while` or `for` loop, which always gives `()`; a `break` with a
    /// value out of one is reported by the jump checks, not here.
    generated: bool,
}

/// Everything stage 3 needs from earlier analysis.
pub(super) struct Context<'a> {
    pub lang: &'a LangItems,
    pub jumps: &'a Jumps,
}

/// What checking one item's body needs to know about where it is written,
/// kept so that a body can be checked on demand (Q44.2).
pub(in crate::types) struct OnDemand {
    /// The trait each default method is in, for `Self` and `self`.
    trait_of: HashMap<(FileId, cyallo_hir::ItemId), DefId>,
    /// The `impl`'s self type each member is in.
    impl_self: HashMap<(FileId, cyallo_hir::ItemId), (FileId, cyallo_hir::TypeId)>,
}

impl Builder<'_> {
    /// Checks every routine body and every `const` value in the program.
    pub(super) fn check_bodies(&mut self) {
        self.prepare_on_demand();
        for index in 0..self.program.files.len() {
            let file = FileId(crate::program::to_index(index));
            let program = self.program;
            for item in program.file(file).hir.item_ids() {
                self.check_item(DefId { file, item });
            }
        }
    }

    /// Finds what checking a body on demand needs, once: every `impl`, and
    /// where each item is written. Before this, nothing is checked on
    /// demand, and nothing runs.
    pub(super) fn prepare_on_demand(&mut self) {
        if self.on_demand.is_some() {
            return;
        }
        self.collect_impls();
        // The trait each default method is in, for `Self` and `self`.
        let mut trait_of = HashMap::default();
        for index in 0..self.program.files.len() {
            let file = FileId(crate::program::to_index(index));
            let program = self.program;
            for item in program.file(file).hir.item_ids() {
                let def = DefId { file, item };
                let is_trait = match self.program.file(file).hir.item(item).kind {
                    ItemKind::Const { .. } => {
                        self.const_class(def) == ConstClass::Nominal(super::NominalKind::Trait)
                    }
                    ItemKind::Routine(_) => {
                        self.table.routines.get(&def).is_some_and(|s| s.builds_type)
                    }
                    _ => false,
                };
                if is_trait {
                    let (members, _) = self.trait_parts(def);
                    for m in members.iter().copied() {
                        trait_of.insert((file, m), def);
                        self.table
                            .member_traits
                            .insert(DefId { file, item: m }, def);
                    }
                }
            }
        }
        // The `impl` each item is in, for `Self` and `self`.
        let mut impl_self = HashMap::default();
        for (index, source) in self.program.files.iter().enumerate() {
            let file = FileId(crate::program::to_index(index));
            for item in source.hir.item_ids() {
                if let ItemKind::Impl { self_ty, items, .. } = source.hir.item(item).kind {
                    for &member in source.hir.list(items) {
                        impl_self.insert((file, member), (file, self_ty));
                        self.table
                            .member_impls
                            .insert(DefId { file, item: member }, DefId { file, item });
                    }
                }
            }
        }
        self.on_demand = Some(OnDemand {
            trait_of,
            impl_self,
        });
        let cx = Context {
            lang: self.lang,
            jumps: self.jumps,
        };
        self.resolve_named_projections(&cx);
    }

    /// Checks the body of the routine or `const` item `def`, once, if it
    /// has one to check. Checking another body may be paused while this
    /// one is checked, to evaluate what it needs (Q44.2).
    pub(in crate::types) fn check_item(&mut self, def: DefId) {
        let Some(on_demand) = &self.on_demand else {
            return;
        };
        if !self.checked.insert(def) {
            return;
        }
        let file = def.file;
        let trait_def = on_demand.trait_of.get(&(file, def.item)).copied();
        let self_ty = self.self_ty_in(def);
        let cx = Context {
            lang: self.lang,
            jumps: self.jumps,
        };
        let reported = self.errors.len();
        let checked = match self.program.file(file).hir.item(def.item).kind {
            ItemKind::Routine(routine) => match routine.body {
                // A type-building `fn` whose body only writes a type out
                // is expanded by substitution, not run (Q44.8).
                Some(body) if !self.table.routines[&def].builds_type || self.computes(def) => {
                    let mut checker = Checker::new(self, &cx, def, self_ty);
                    checker.trait_def = trait_def;
                    checker.routine(body);
                    true
                }
                _ => false,
            },
            ItemKind::Const {
                value: Some(value),
                ty,
                ..
            } if matches!(
                self.const_class(def),
                ConstClass::Value | ConstClass::Computed
            ) =>
            {
                let mut checker = Checker::new(self, &cx, def, self_ty);
                checker.const_value(value, ty);
                true
            }
            _ => false,
        };
        if checked && !self.errors[reported..].iter().any(|e| !e.is_warning()) {
            self.ready.insert(def);
        }
    }

    /// `Self` in the item `def`: its `impl`'s self type, or what implements
    /// the trait a default method is in.
    fn self_ty_in(&mut self, def: DefId) -> Option<TyId> {
        let on_demand = self.on_demand.as_ref()?;
        let trait_def = on_demand.trait_of.get(&(def.file, def.item)).copied();
        let impl_self = on_demand.impl_self.get(&(def.file, def.item)).copied();
        match impl_self {
            Some((f, t)) => Some(self.ty(f, t)),
            None => trait_def.map(|t| self.table.intern(TyKind::SelfTy(Some(t)))),
        }
    }

    /// Checks `written`, written in a type in `owner` (an array length or
    /// a value argument), as a value of type `expected`, once: an
    /// anonymous `const` of its own (Q44.8). True if it checked without an
    /// error.
    pub(in crate::types) fn check_anon(
        &mut self,
        written: Written,
        owner: DefId,
        expected: TyId,
    ) -> bool {
        self.prepare_on_demand();
        if let Some(&ok) = self.anon_checked.get(&written) {
            return ok;
        }
        self.anon_checked.insert(written, false);
        let trait_def = self
            .on_demand
            .as_ref()
            .and_then(|o| o.trait_of.get(&(owner.file, owner.item)).copied());
        let self_ty = self.self_ty_in(owner);
        let cx = Context {
            lang: self.lang,
            jumps: self.jumps,
        };
        let reported = self.errors.len();
        {
            let mut checker = Checker::new(self, &cx, owner, self_ty);
            checker.trait_def = trait_def;
            match written {
                Written::Expr(_, expr) => checker.anon(expr, expected),
                Written::Path(_, ty) => checker.anon_path(ty, expected),
                // A count is known, and of the type it is counted as; an
                // expression applied to a call's arguments is checked as
                // written.
                Written::Count(_) | Written::Applied(_) => {}
            }
        }
        let ok = !self.errors[reported..].iter().any(|e| !e.is_warning());
        self.anon_checked.insert(written, ok);
        ok
    }
}

/// An associated type of a type not known yet: the variable that stands for
/// it, the type, the name, and the trait it is meant through, if one is.
type Awaited = (TyId, TyId, Symbol, Option<TyId>);

/// Checks one body.
struct Checker<'c, 'b, 'a> {
    b: &'c mut Builder<'b>,
    cx: &'c Context<'a>,
    file: FileId,
    def: DefId,
    /// The `impl`'s self type, for `Self` and `self`.
    self_ty: Option<TyId>,
    /// The first variable number of this body.
    base: u32,
    vars: Vec<Var>,
    /// The variables bound while a probe runs, to unbind if it fails.
    trail: Vec<usize>,
    /// How many probes are running.
    probing: u32,
    /// The type a `return` gives.
    ret: TyId,
    /// The type of each binding pattern.
    locals: HashMap<PatId, TyId>,
    /// The type of each generated binding `<_n>`.
    generated: HashMap<u32, TyId>,
    /// The loops and labeled blocks being checked.
    loops: HashMap<ExprId, LoopTy>,
    /// Uses of an untyped integer `const`, to check its value fits the
    /// type each use gives it: the use, that type and the value.
    const_uses: Vec<(Span, TyId, IBig)>,
    /// Integer literals, to check their values fit: the literal, its type,
    /// and whether a `-` came first.
    literals: Vec<(Span, TyId, bool)>,
    /// Operators on a literal's variable, to judge on the type it ends as.
    literal_operands: Vec<(Span, TyId, operator::Operator)>,
    /// The types each call's generic parameters are taken to be, for the
    /// table.
    generic_args: Vec<(ExprId, Vec<TyId>)>,
    /// `let` bindings with no annotation, to report one whose literal type
    /// nothing fixed.
    lets: Vec<(PatId, Span)>,
    /// Each expression's type, to resolve at the end.
    exprs: Vec<(ExprId, TyId)>,
    /// True once a type that isn't known while checking this body appears
    /// ([`known::Known::Pending`]); then an unfixed literal is not
    /// reported, since that type may have fixed it.
    incomplete: bool,
    /// The questions waiting for a variable to be bound.
    obligations: Vec<obligation::Obligation>,
    /// Associated types of variables an instantiation met: the variable
    /// standing for each, its base and its name, until whoever
    /// instantiated, having a span to report at, asks after them.
    awaited: Vec<Awaited>,
    /// The trait a default method is in.
    trait_def: Option<DefId>,
    /// While a trait member's signature is compared with its `impl`'s:
    /// the two items, whose generic parameters are one.
    renamed: Option<(DefId, DefId)>,
    /// True once the body's inference is over and its bounds are judged.
    closed: bool,
    /// How deeply associated `const`s are being looked up.
    projections: Vec<(TyId, Symbol, Option<DefId>)>,
    /// The associated types that nothing said more about, each with what
    /// [`Self::rebound`] was then: asked again only once it changes, as
    /// asking about `T::A::A` asks about `T::A` several times.
    unresolved: HashMap<TyId, u64>,
    /// How often a variable was bound or unbound.
    rebound: u64,
    /// What the last conversion to a view found, to report.
    view_notes: Vec<view::ViewNote>,
    /// The traits in scope for the method or associated item being looked
    /// up; `None` considers every trait.
    scope: Option<Vec<DefId>>,
    /// The member a call chose by its arguments, for the path it calls.
    chosen_member: Option<(ExprId, traits::Found)>,
    /// The traits that gave the last method looked up, when more than one.
    ambiguous: Vec<DefId>,
    /// What the assignments being typed write to, innermost last: a
    /// field among them is written, not read.
    targets: Vec<assign::Target>,
    /// The places the body changes, to index through `IndexMut` once
    /// types are known.
    changed: Vec<ExprId>,
    /// The bounds of generic routines used, to check once inference is
    /// done.
    bound_checks: Vec<BoundCheck>,
    /// `fn` or `const` while checking a pure context (Q17, Q36).
    pure: Option<&'static str>,
    /// The routine's parameters by binding pattern, with their positions.
    param_pats: HashMap<PatId, u32>,
    /// Whether the routine has a `self` parameter, at position 0.
    has_self: bool,
    /// The parameters of the closures being checked, which are given too.
    closure_pats: rustc_hash::FxHashSet<PatId>,
    /// What a pure context did, to decide once types are inferred.
    purity_notes: Vec<purity::Note>,
    /// The argument types `check_args` last found.
    arg_types: Vec<TyId>,
    goals: Vec<(TyId, DefId)>,
    /// What each initializer passes its trait's routine: the array of a
    /// `::[..]`, by the initializer.
    inits: Vec<(ExprId, TyId)>,
    /// The values of `gc` and `frozen gc` allocations: one put straight
    /// on the `gc` heap, as `gc Vec::new()`, is traced there.
    gc_values: Vec<ExprId>,
    /// The `gc ref`s made, checked once types are known (Q34.5).
    gc_refs: Vec<gc_ref::Made>,
    /// Each expression whose anonymous record became a record type, and
    /// that type.
    records: Vec<(ExprId, TyId)>,
    /// The calls a pure context made.
    pending_sites: Vec<purity::Site>,
    /// True if the operator `impl` last found is a `proc` (Q35.4).
    proc_operator: bool,
    /// The shallowest marker computation a provisional answer assumed,
    /// so a result that relied on an outer one isn't kept.
    marker_low: usize,
    /// How many `unsafe` blocks are around what is being checked.
    unsafe_depth: u32,
    /// The expression whose value the next `coerce` converts, to record a
    /// coercion to a trait object on.
    coercing: Option<ExprId>,
    /// A coercion to a trait object the last `coerces` allowed: the type
    /// behind the reference, and the `dyn` type.
    pending_dyn: Option<(TyId, TyId)>,
    /// The record type an anonymous record became in the last `coerces`.
    pending_record: Option<TyId>,
}

/// A generic parameter's bound to check at a use of its routine.
struct BoundCheck {
    /// The path that names the routine, or the call or operator.
    expr: ExprId,
    /// What an `impl` met here is chosen for.
    of: super::ChosenFor,
    /// The variable standing for the parameter, or `Self`.
    ty: TyId,
    /// What is wanted of it.
    wanted: Wanted,
}

/// What a [`BoundCheck`] wants.
enum Wanted {
    /// The bound of the generic parameter `param`, with the routine's
    /// other parameters put in, reported if it isn't met. With none, only
    /// the implicit `Sized` is checked.
    Bound { bound: Option<TyId>, param: Symbol },
    /// The `impl` of `trait_def` for `Self`, asked as `asked` says, only
    /// recorded: an operator reports for itself what it doesn't apply to.
    Impl {
        trait_def: DefId,
        asked: traits::Inst,
    },
    /// The same for a call of a trait member, which nothing else checks:
    /// reported if `Self` doesn't implement the trait.
    Called {
        trait_def: DefId,
        asked: traits::Inst,
    },
    /// The `impl` at `index` already chosen, matched with `inst`, only
    /// recorded.
    Known { index: usize, inst: traits::Inst },
    /// A reference coerced to `target`, a reference to the trait object
    /// `object`: its `impl`s are chosen, checked and recorded.
    Dyn { target: TyId, object: TyId },
}

/// The working lists of a [`Checker`], kept in the builder between
/// bodies: each checker takes them, and gives them back cleared when it is
/// dropped, so checking a body allocates only when it needs more room than
/// any body before it.
#[derive(Default)]
pub(in crate::types) struct Buffers {
    vars: Vec<Var>,
    trail: Vec<usize>,
    locals: HashMap<PatId, TyId>,
    generated: HashMap<u32, TyId>,
    loops: HashMap<ExprId, LoopTy>,
    const_uses: Vec<(Span, TyId, IBig)>,
    literals: Vec<(Span, TyId, bool)>,
    /// Operators on a literal's variable, to judge on the type it ends as.
    literal_operands: Vec<(Span, TyId, operator::Operator)>,
    /// The types each call's generic parameters are taken to be, for the
    /// table.
    generic_args: Vec<(ExprId, Vec<TyId>)>,
    lets: Vec<(PatId, Span)>,
    exprs: Vec<(ExprId, TyId)>,
    view_notes: Vec<view::ViewNote>,
    ambiguous: Vec<DefId>,
    bound_checks: Vec<BoundCheck>,
    param_pats: HashMap<PatId, u32>,
    closure_pats: rustc_hash::FxHashSet<PatId>,
    purity_notes: Vec<purity::Note>,
    arg_types: Vec<TyId>,
    goals: Vec<(TyId, DefId)>,
    projections: Vec<(TyId, Symbol, Option<DefId>)>,
    unresolved: HashMap<TyId, u64>,
    inits: Vec<(ExprId, TyId)>,
    gc_values: Vec<ExprId>,
    gc_refs: Vec<gc_ref::Made>,
    records: Vec<(ExprId, TyId)>,
    pending_sites: Vec<purity::Site>,
    targets: Vec<assign::Target>,
    /// The places the body changes, to index through `IndexMut` once
    /// types are known.
    changed: Vec<ExprId>,
    obligations: Vec<obligation::Obligation>,
    awaited: Vec<Awaited>,
}

impl Buffers {
    /// Empties every list, keeping its capacity.
    fn clear(&mut self) {
        self.vars.clear();
        self.trail.clear();
        self.locals.clear();
        self.generated.clear();
        self.loops.clear();
        self.literals.clear();
        self.const_uses.clear();
        self.lets.clear();
        self.exprs.clear();
        self.view_notes.clear();
        self.ambiguous.clear();
        self.bound_checks.clear();
        self.param_pats.clear();
        self.closure_pats.clear();
        self.purity_notes.clear();
        self.arg_types.clear();
        self.goals.clear();
        self.projections.clear();
        self.unresolved.clear();
        self.inits.clear();
        self.gc_values.clear();
        self.gc_refs.clear();
        self.records.clear();
        self.pending_sites.clear();
        self.targets.clear();
        self.changed.clear();
        self.obligations.clear();
        self.awaited.clear();
    }
}

impl Drop for Checker<'_, '_, '_> {
    fn drop(&mut self) {
        let mut buffers = Buffers {
            vars: std::mem::take(&mut self.vars),
            trail: std::mem::take(&mut self.trail),
            locals: std::mem::take(&mut self.locals),
            generated: std::mem::take(&mut self.generated),
            loops: std::mem::take(&mut self.loops),
            literals: std::mem::take(&mut self.literals),
            literal_operands: std::mem::take(&mut self.literal_operands),
            generic_args: std::mem::take(&mut self.generic_args),
            const_uses: std::mem::take(&mut self.const_uses),
            lets: std::mem::take(&mut self.lets),
            exprs: std::mem::take(&mut self.exprs),
            view_notes: std::mem::take(&mut self.view_notes),
            ambiguous: std::mem::take(&mut self.ambiguous),
            bound_checks: std::mem::take(&mut self.bound_checks),
            param_pats: std::mem::take(&mut self.param_pats),
            closure_pats: std::mem::take(&mut self.closure_pats),
            purity_notes: std::mem::take(&mut self.purity_notes),
            arg_types: std::mem::take(&mut self.arg_types),
            goals: std::mem::take(&mut self.goals),
            projections: std::mem::take(&mut self.projections),
            unresolved: std::mem::take(&mut self.unresolved),
            inits: std::mem::take(&mut self.inits),
            gc_values: std::mem::take(&mut self.gc_values),
            gc_refs: std::mem::take(&mut self.gc_refs),
            records: std::mem::take(&mut self.records),
            pending_sites: std::mem::take(&mut self.pending_sites),
            targets: std::mem::take(&mut self.targets),
            changed: std::mem::take(&mut self.changed),
            obligations: std::mem::take(&mut self.obligations),
            awaited: std::mem::take(&mut self.awaited),
        };
        buffers.clear();
        self.b.checker_buffers = buffers;
        // The variables above a paused body's are free again.
        self.b.var_top = self.base;
    }
}

impl<'c, 'b, 'a> Checker<'c, 'b, 'a> {
    fn new(b: &'c mut Builder<'b>, cx: &'c Context<'a>, def: DefId, self_ty: Option<TyId>) -> Self {
        // Above the variables of any body paused for this one (Q44.2).
        let base = b.var_top;
        let ret = b.unit_id;
        let buffers = std::mem::take(&mut b.checker_buffers);
        Self {
            b,
            cx,
            file: def.file,
            def,
            self_ty,
            base,
            vars: buffers.vars,
            trail: buffers.trail,
            probing: 0,
            ret,
            locals: buffers.locals,
            generated: buffers.generated,
            loops: buffers.loops,
            literals: buffers.literals,
            literal_operands: buffers.literal_operands,
            generic_args: buffers.generic_args,
            const_uses: buffers.const_uses,
            lets: buffers.lets,
            exprs: buffers.exprs,
            incomplete: false,
            obligations: buffers.obligations,
            awaited: buffers.awaited,
            trait_def: None,
            renamed: None,
            closed: false,
            projections: buffers.projections,
            unresolved: buffers.unresolved,
            rebound: 0,
            view_notes: buffers.view_notes,
            scope: None,
            chosen_member: None,
            ambiguous: buffers.ambiguous,
            targets: buffers.targets,
            changed: buffers.changed,
            bound_checks: buffers.bound_checks,
            pure: None,
            param_pats: buffers.param_pats,
            has_self: false,
            closure_pats: buffers.closure_pats,
            purity_notes: buffers.purity_notes,
            arg_types: buffers.arg_types,
            goals: buffers.goals,
            inits: buffers.inits,
            gc_values: buffers.gc_values,
            gc_refs: buffers.gc_refs,
            records: buffers.records,
            unsafe_depth: 0,
            proc_operator: false,
            marker_low: usize::MAX,
            pending_sites: buffers.pending_sites,
            coercing: None,
            pending_dyn: None,
            pending_record: None,
        }
    }

    // ---- Types ----

    fn intern(&mut self, kind: TyKind) -> TyId {
        self.b.table.intern(kind)
    }

    fn kind(&self, ty: TyId) -> TyKind {
        self.b.table.kind(ty).clone()
    }

    fn unit(&mut self) -> TyId {
        self.b.unit_id
    }

    fn prim(&mut self, p: Prim) -> TyId {
        match self.b.prim_ids.get(&p) {
            Some(&id) => id,
            None => {
                let id = self.intern(TyKind::Prim(p));
                self.b.prim_ids.insert(p, id);
                id
            }
        }
    }

    fn fresh(&mut self, kind: VarKind) -> TyId {
        let id = self.base + crate::program::to_index(self.vars.len());
        self.vars.push(Var { kind, bound: None });
        // A body checked while this one is paused numbers its own above.
        self.b.var_top = id + 1;
        self.intern(TyKind::Var(id))
    }

    /// The variable's slot, if `id` is one of this body's.
    fn var(&self, id: u32) -> Option<usize> {
        id.checked_sub(self.base)
            .map(|i| i as usize)
            .filter(|&i| i < self.vars.len())
    }

    /// `ty` with bound variables followed, and a call that is an alias
    /// replaced by what it names.
    fn shallow(&mut self, ty: TyId) -> TyId {
        let mut ty = ty;
        for _ in 0..crate::types::MAX_NESTING {
            match *self.b.table.kind(ty) {
                TyKind::Var(id) => match self.var(id).and_then(|i| self.vars[i].bound) {
                    Some(bound) => ty = bound,
                    None => return ty,
                },
                // A written `Self::Item` or `I::Item` of this body's item.
                TyKind::Deferred(file, written) => match self.own_projection(file, written) {
                    Some(to) => ty = to,
                    None => return ty,
                },
                // What the base became may name the type now.
                TyKind::Projection { base, name } => {
                    if self.unresolved.get(&ty) == Some(&self.rebound) {
                        return ty;
                    }
                    let asked = self.rebound;
                    match self.project(base, name, None) {
                        Some(to) => ty = to,
                        None => {
                            // While another is being looked for, "none" may
                            // only mean that this one leads back to it.
                            if self.projections.is_empty() {
                                self.unresolved.insert(ty, asked);
                            }
                            return ty;
                        }
                    }
                }
                TyKind::Apply { .. } => {
                    let alias = match self.b.table.expansions.get(&ty) {
                        Some(Expansion::Alias(to)) => Some(*to),
                        Some(_) => None,
                        None => match self.expansion(ty) {
                            Some(Expansion::Alias(to)) => Some(to),
                            _ => None,
                        },
                    };
                    match alias {
                        Some(to) => ty = to,
                        None => return ty,
                    }
                }
                TyKind::InRange { base, start, end } => {
                    if let Some(Expansion::Alias(to)) = self.b.table.expansions.get(&ty) {
                        ty = *to;
                        continue;
                    }
                    let base = self.shallow(base);
                    let Some(to) = self.b.in_range(base, start, end) else {
                        return ty;
                    };
                    if !self.b.table.has_var(ty) {
                        self.b.table.record_expansion(ty, Expansion::Alias(to));
                    }
                    ty = to;
                }
                // A `const` whose type was computed.
                TyKind::Const(def) => {
                    if !self.b.table.computed.contains_key(&def) {
                        self.b.computed_or_value(def);
                    }
                    match self.b.table.computed.get(&def) {
                        Some(&to) => ty = to,
                        None => return ty,
                    }
                }
                _ => return ty,
            }
        }
        ty
    }

    /// What the call `ty` expands to, expanding it now if no earlier stage
    /// did (a call with inference variables in it).
    fn expansion(&mut self, ty: TyId) -> Option<Expansion> {
        if let Some(found) = self.b.table.expansions.get(&ty) {
            return Some(found.clone());
        }
        let TyKind::Apply { def, args } = self.kind(ty) else {
            return None;
        };
        let expansion = self.b.expand(def, &args);
        self.b.table.record_expansion(ty, expansion.clone());
        Some(expansion)
    }

    /// `ty` with every variable resolved: an unbound one becomes unknown,
    /// a literal's its literal type, and a string literal's `&utf8`.
    fn resolve(&mut self, ty: TyId) -> TyId {
        self.resolve_depth(ty, 0)
    }

    fn resolve_depth(&mut self, ty: TyId, depth: u32) -> TyId {
        if depth > crate::types::MAX_NESTING || !self.b.table.has_var(ty) {
            return ty;
        }
        let kind = self.kind(ty);
        if let TyKind::Var(id) = kind {
            let Some(i) = self.var(id) else { return ty };
            return match self.vars[i] {
                Var {
                    bound: Some(bound), ..
                } => self.resolve_depth(bound, depth + 1),
                Var {
                    kind: VarKind::Int, ..
                } => self.intern(TyKind::Literal(LitTy::Int)),
                Var {
                    kind: VarKind::Float,
                    ..
                } => self.intern(TyKind::Literal(LitTy::Float)),
                Var {
                    kind: VarKind::Str, ..
                } => self.text_ref(Prim::Utf8),
                Var {
                    kind: VarKind::Any, ..
                } => self.intern(TyKind::Unknown),
            };
        }
        self.map(ty, &mut |c, t| Some(c.resolve_depth(t, depth + 1)))
    }

    /// `&utf8` or `&utf16`.
    fn text_ref(&mut self, text: Prim) -> TyId {
        let inner = self.prim(text);
        self.intern(TyKind::Ref {
            region: Region::Elided,
            mutable: false,
            inner,
        })
    }

    /// `ty` with `f` applied to each type directly inside it.
    fn map(&mut self, ty: TyId, f: &mut dyn FnMut(&mut Self, TyId) -> Option<TyId>) -> TyId {
        let kind = self.kind(ty);
        let mut mapped = Mapped { checker: self, f };
        match fold_kind(kind, &mut mapped) {
            Some(new) => self.intern(new),
            None => ty,
        }
    }

    // ---- Bodies ----

    // ---- Expressions ----

    // ---- Closures ----
}

/// A [`Checker::map`] walk: `f`'s answer for each part, or the part.
struct Mapped<'m, 'c, 'b, 'a> {
    checker: &'m mut Checker<'c, 'b, 'a>,
    f: &'m mut dyn FnMut(&mut Checker<'c, 'b, 'a>, TyId) -> Option<TyId>,
}

impl TypeFold for Mapped<'_, '_, '_, '_> {
    fn ty(&mut self, ty: TyId) -> TyId {
        (self.f)(self.checker, ty).unwrap_or(ty)
    }
}

fn is_rest(c: &Checker<'_, '_, '_>, pat: PatId) -> bool {
    matches!(c.b.program.file(c.file).hir.pat(pat).kind, PatKind::Rest)
}

/// How much a kind of routine may do: a routine converts to a kind that
/// may do more.
fn routine_rank(kind: RoutineKind) -> u8 {
    match kind {
        RoutineKind::Fn => 0,
        RoutineKind::Proc => 1,
        RoutineKind::UnsafeProc => 2,
    }
}

fn is_arithmetic(op: BinaryOp) -> bool {
    matches!(
        op,
        BinaryOp::Add
            | BinaryOp::Sub
            | BinaryOp::Mul
            | BinaryOp::Div
            | BinaryOp::Rem
            | BinaryOp::BitAnd
            | BinaryOp::BitOr
            | BinaryOp::BitXor
    )
}

/// How the compound assignment `op` is written.
fn assign_op_text(op: cyallo_hir::hir::AssignOp) -> &'static str {
    use cyallo_hir::hir::AssignOp as A;
    match op {
        A::Assign => "=",
        A::Add => "+=",
        A::Sub => "-=",
        A::Mul => "*=",
        A::Div => "/=",
        A::Rem => "%=",
        A::BitXor => "^=",
        A::BitAnd => "&=",
        A::BitOr => "|=",
        A::Shl => "<<=",
        A::Shr => ">>=",
    }
}

fn op_text(op: BinaryOp) -> &'static str {
    match op {
        BinaryOp::Mul => "*",
        BinaryOp::Div => "/",
        BinaryOp::Rem => "%",
        BinaryOp::Add => "+",
        BinaryOp::Sub => "-",
        BinaryOp::Shl => "<<",
        BinaryOp::Shr => ">>",
        BinaryOp::BitAnd => "&",
        BinaryOp::BitXor => "^",
        BinaryOp::BitOr => "|",
        BinaryOp::Eq => "==",
        BinaryOp::Ne => "!=",
        BinaryOp::Lt => "<",
        BinaryOp::Le => "<=",
        BinaryOp::Gt => ">",
        BinaryOp::Ge => ">=",
        BinaryOp::And => "&&",
        BinaryOp::Or => "||",
    }
}

/// The trait a binary operator goes through (Q35.1). `&&` and `||` go
/// through none, so a caller must have handled them.
fn binary_trait(op: BinaryOp) -> LangDecl {
    Operator::binary(op)
        .expect("`&&` and `||` are handled before an operator trait is asked for")
        .lang_trait()
}

/// The trait of a compound assignment, as MIR calls it. Plain `=` has none.
fn compound_trait(op: cyallo_hir::hir::AssignOp) -> LangDecl {
    Operator::assign(op)
        .expect("plain `=` is not a compound assignment")
        .lang_trait()
}

/// The binary operator a compound assignment applies.
fn assign_op(op: cyallo_hir::hir::AssignOp) -> BinaryOp {
    Operator::applied(op).expect("plain `=` is not a compound assignment")
}

/// A literal's text, borrowed from the source. Literals are ASCII.
fn literal_text(program: &crate::program::Program, file: FileId, span: Span) -> &str {
    let bytes = program.file(file).source.bytes();
    bytes
        .get(span.start as usize..span.end as usize)
        .and_then(|b| std::str::from_utf8(b).ok())
        .unwrap_or_default()
}

/// The type a numeric literal's suffix names, as `u8` in `42u8`.
pub(super) fn suffix(text: &str) -> Option<Prim> {
    crate::literal::number_type(split_suffix(text).1)
}

/// True if the integer `value` is in the range of `ty`. A non-integer type
/// always fits: the value converts to a float.
pub(in crate::types) fn value_fits(value: &IBig, ty: Prim) -> bool {
    if !ty.is_int() {
        return true;
    }
    let bits = ty.bits() as usize;
    let (low, high) = if ty.is_signed() {
        let half = IBig::ONE << (bits - 1);
        (-half.clone(), half - IBig::ONE)
    } else {
        (IBig::ZERO, (IBig::ONE << bits) - IBig::ONE)
    };
    low <= *value && *value <= high
}

/// True if the integer literal `text` (with a `-` before it if
/// `negative`) fits the integer type `ty`. A non-integer type always
/// fits: the literal converts to a float.
fn int_fits(text: &str, negative: bool, ty: Prim) -> bool {
    if !ty.is_int() {
        return true;
    }
    let Some(value) = IntLiteral::new(text).magnitude() else {
        return false;
    };
    let bits = ty.bits();
    if ty.is_signed() {
        let limit = 1u128 << (bits - 1);
        if negative {
            value <= limit
        } else {
            value < limit
        }
    } else {
        !negative && (bits == u128::BITS || value < (1u128 << bits))
    }
}
