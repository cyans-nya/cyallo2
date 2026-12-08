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
//! Not yet (stage 3b): method calls, operators on other types (through
//! their traits), indexing anything but arrays and slices, closures,
//! initializers, `delete`, and the desugared `for` and `?`, which call
//! trait members. Such an expression gets an unknown type, which is never
//! reported, so nothing here complains about what 3b will accept.

use crate::types::Value;
use crate::types::comptime::ArgValue;
use cyallo_hir::hir::{
    AllocKind, BinaryOp, BindingName, CastKind, ExprKind, FieldName, ItemKind, LitKind, ParamKind,
    PatKind, PathRef, PointerKind, RoutineKind, SelfMode, StmtKind, UnaryOp,
};
use cyallo_hir::{ExprId, PatId};
use cyallo_lexer::{Span, Symbol};
use dashu_int::IBig;
use rustc_hash::{FxHashMap as HashMap, FxHashSet as HashSet};

use super::{
    Builder, ConstClass, Expansion, FieldTy, LitTy, ParamSig, Region, TyArg, TyId, TyKind,
};
use crate::error::AirError;
use crate::flow::Jumps;
use crate::lang::{LangItems, LangTarget};
use crate::prim::{Prim, PrimClass};
use crate::program::FileId;
use crate::res::{DefId, Local, Res};

mod hidden;
mod init;
mod marker;
mod purity;
mod trait_object;
mod traits;
mod view;
pub(super) use marker::{Marker, Marking};
pub(super) use purity::Purity;

pub(super) use traits::Impls;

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
                    for m in members {
                        trait_of.insert((file, m), def);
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
                    }
                }
            }
        }
        self.on_demand = Some(OnDemand {
            trait_of,
            impl_self,
        });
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
            None if trait_def.is_some() => Some(self.table.intern(TyKind::SelfTy)),
            None => None,
        }
    }

    /// Checks `expr`, written in a type in `owner` (an array length or a
    /// value argument), as a value of type `expected`, once: an anonymous
    /// `const` of its own (Q44.8). True if it checked without an error.
    pub(in crate::types) fn check_anon(
        &mut self,
        file: FileId,
        expr: ExprId,
        owner: DefId,
        expected: TyId,
    ) -> bool {
        self.prepare_on_demand();
        if let Some(&ok) = self.anon_checked.get(&(file, expr)) {
            return ok;
        }
        self.anon_checked.insert((file, expr), false);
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
            checker.anon(expr, expected);
        }
        let ok = !self.errors[reported..].iter().any(|e| !e.is_warning());
        self.anon_checked.insert((file, expr), ok);
        ok
    }
}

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
    /// `let` bindings with no annotation, to report one whose literal type
    /// nothing fixed.
    lets: Vec<(PatId, Span)>,
    /// Each expression's type, to resolve at the end.
    exprs: Vec<(ExprId, TyId)>,
    /// True once something stage 3a can't check appears; then an unfixed
    /// literal is not reported, since stage 3b may fix it.
    incomplete: bool,
    /// The trait a default method is in.
    trait_def: Option<DefId>,
    /// How deeply associated `const`s are being looked up.
    projecting: u32,
    /// What the last conversion to a view found, to report.
    view_notes: Vec<view::ViewNote>,
    /// The traits in scope for the method or associated item being looked
    /// up; `None` considers every trait.
    scope: Option<Vec<DefId>>,
    /// The traits that gave the last method looked up, when more than one.
    ambiguous: Vec<DefId>,
    /// Set while the field an assignment writes is checked: writing an
    /// optional field takes a `T`, where reading it gives an `Option(T)`.
    writing_field: bool,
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
    /// What each initializer passes its trait's routine: the array of a
    /// `::[..]`, by the initializer.
    inits: Vec<(ExprId, TyId)>,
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
    /// recorded: what doesn't meet it is reported where it is used.
    Impl {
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
    lets: Vec<(PatId, Span)>,
    exprs: Vec<(ExprId, TyId)>,
    view_notes: Vec<view::ViewNote>,
    ambiguous: Vec<DefId>,
    bound_checks: Vec<BoundCheck>,
    param_pats: HashMap<PatId, u32>,
    closure_pats: rustc_hash::FxHashSet<PatId>,
    purity_notes: Vec<purity::Note>,
    arg_types: Vec<TyId>,
    inits: Vec<(ExprId, TyId)>,
    pending_sites: Vec<purity::Site>,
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
        self.inits.clear();
        self.pending_sites.clear();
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
            inits: std::mem::take(&mut self.inits),
            pending_sites: std::mem::take(&mut self.pending_sites),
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
            const_uses: buffers.const_uses,
            lets: buffers.lets,
            exprs: buffers.exprs,
            incomplete: false,
            trait_def: None,
            projecting: 0,
            view_notes: buffers.view_notes,
            scope: None,
            ambiguous: buffers.ambiguous,
            writing_field: false,
            bound_checks: buffers.bound_checks,
            pure: None,
            param_pats: buffers.param_pats,
            has_self: false,
            closure_pats: buffers.closure_pats,
            purity_notes: buffers.purity_notes,
            arg_types: buffers.arg_types,
            inits: buffers.inits,
            unsafe_depth: 0,
            proc_operator: false,
            marker_low: usize::MAX,
            pending_sites: buffers.pending_sites,
            coercing: None,
            pending_dyn: None,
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

    fn unknown(&mut self) -> TyId {
        self.incomplete = true;
        self.intern(TyKind::Unknown)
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
        let mut go = |c: &mut Self, t: TyId| f(c, t).unwrap_or(t);
        let new = match kind {
            TyKind::Tuple(items) => TyKind::Tuple(items.into_iter().map(|t| go(self, t)).collect()),
            TyKind::Array { elem, len } => TyKind::Array {
                elem: go(self, elem),
                len,
            },
            TyKind::Slice(elem) => TyKind::Slice(go(self, elem)),
            TyKind::Ref {
                region,
                mutable,
                inner,
            } => TyKind::Ref {
                region,
                mutable,
                inner: go(self, inner),
            },
            TyKind::Pointer { kind, inner } => TyKind::Pointer {
                kind,
                inner: go(self, inner),
            },
            TyKind::Apply { def, args } => TyKind::Apply {
                def,
                args: args
                    .into_iter()
                    .map(|a| match a {
                        TyArg::Ty(t) => TyArg::Ty(go(self, t)),
                        other => other,
                    })
                    .collect(),
            },
            TyKind::Shape {
                kind,
                fields,
                open,
                given_up,
            } => TyKind::Shape {
                kind,
                given_up,
                fields: fields
                    .into_iter()
                    .map(|f| FieldTy {
                        ty: go(self, f.ty),
                        ..f
                    })
                    .collect(),
                open,
            },
            TyKind::Enum(variants, given_up) => TyKind::Enum(
                variants
                    .into_iter()
                    .map(|(n, p)| (n, p.map(|p| go(self, p))))
                    .collect(),
                given_up,
            ),
            TyKind::Routine { kind, params, ret } => TyKind::Routine {
                kind,
                params: params.into_iter().map(|t| go(self, t)).collect(),
                ret: go(self, ret),
            },
            _ => return ty,
        };
        self.intern(new)
    }

    /// Makes `a` and `b` the same type, binding variables. False if they
    /// can't be.
    fn unify(&mut self, a: TyId, b: TyId) -> bool {
        let a = self.shallow(a);
        let b = self.shallow(b);
        if a == b {
            return true;
        }
        // The common cases, by reference: no copy of either type.
        {
            let (ka, kb) = (self.b.table.kind(a), self.b.table.kind(b));
            match (ka, kb) {
                // A variable meeting an error takes it, so nothing later
                // reports it again.
                (&TyKind::Var(x), TyKind::Error) => return self.bind_error(x, b),
                (TyKind::Error, &TyKind::Var(y)) => return self.bind_error(y, a),
                (TyKind::Error | TyKind::Unknown, _) | (_, TyKind::Error | TyKind::Unknown) => {
                    return true;
                }
                (TyKind::Prim(Prim::Never), _) | (_, TyKind::Prim(Prim::Never)) => return true,
                // Two distinct primitives, or a primitive and a named type.
                (TyKind::Prim(_) | TyKind::Named(_), TyKind::Prim(_) | TyKind::Named(_)) => {
                    return false;
                }
                (&TyKind::Var(x), &TyKind::Var(y)) => return self.join_vars(x, a, y, b),
                (&TyKind::Var(x), _) => return self.bind(x, b),
                (_, &TyKind::Var(y)) => return self.bind(y, a),
                _ => {}
            }
        }
        let (ka, kb) = (self.kind(a), self.kind(b));
        match (&ka, &kb) {
            // Already reported, or for stage 3b: never a new error.
            (TyKind::Error | TyKind::Unknown, _) | (_, TyKind::Error | TyKind::Unknown) => true,
            // `never` fits anywhere.
            (TyKind::Prim(Prim::Never), _) | (_, TyKind::Prim(Prim::Never)) => true,
            (TyKind::Var(x), TyKind::Var(y)) => self.join_vars(*x, a, *y, b),
            (TyKind::Var(x), _) => self.bind(*x, b),
            (_, TyKind::Var(y)) => self.bind(*y, a),
            (TyKind::Tuple(x), TyKind::Tuple(y)) => {
                x.len() == y.len()
                    && x.clone()
                        .iter()
                        .zip(y.clone())
                        .all(|(p, q)| self.unify(*p, q))
            }
            (TyKind::Array { elem: x, len: n }, TyKind::Array { elem: y, len: m }) => {
                self.same_length(*n, *m) && self.unify(*x, *y)
            }
            (TyKind::Slice(x), TyKind::Slice(y)) => self.unify(*x, *y),
            (
                TyKind::Ref {
                    mutable: m1,
                    inner: x,
                    ..
                },
                TyKind::Ref {
                    mutable: m2,
                    inner: y,
                    ..
                },
            ) => m1 == m2 && self.unify(*x, *y),
            (TyKind::Pointer { kind: k1, inner: x }, TyKind::Pointer { kind: k2, inner: y }) => {
                k1 == k2 && self.unify(*x, *y)
            }
            (TyKind::Apply { def: d1, args: x }, TyKind::Apply { def: d2, args: y }) => {
                let def = *d1;
                d1 == d2
                    && x.len() == y.len()
                    && x.iter()
                        .zip(y)
                        .enumerate()
                        .all(|(i, (p, q))| self.same_type_arg(def, i, p, q))
            }
            (
                TyKind::Shape {
                    kind: k1,
                    fields: x,
                    ..
                },
                TyKind::Shape {
                    kind: k2,
                    fields: y,
                    ..
                },
            ) => {
                k1 == k2
                    && x.len() == y.len()
                    && x.clone()
                        .iter()
                        .zip(y.clone())
                        .all(|(p, q)| p.name == q.name && self.unify(p.ty, q.ty))
            }
            // A `fn` and a `proc` are different types; `coerces` lets a `fn`
            // stand where a `proc` goes, never the other way (Q17.4).
            (
                TyKind::Routine {
                    kind: k1,
                    params: p1,
                    ret: r1,
                },
                TyKind::Routine {
                    kind: k2,
                    params: p2,
                    ret: r2,
                },
            ) => {
                k1 == k2
                    && p1.len() == p2.len()
                    && p1
                        .clone()
                        .iter()
                        .zip(p2.clone())
                        .all(|(p, q)| self.unify(*p, q))
                    && self.unify(*r1, *r2)
            }
            // Types only evaluation or stage 3b can tell apart.
            (TyKind::Deferred(..) | TyKind::Const(_) | TyKind::Inline(..), _)
            | (_, TyKind::Deferred(..) | TyKind::Const(_) | TyKind::Inline(..)) => true,
            _ => false,
        }
    }

    /// Binds the unbound variable `id` to `to`, if its kind allows.
    fn bind(&mut self, id: u32, to: TyId) -> bool {
        let Some(i) = self.var(id) else { return false };
        let fits = match self.vars[i].kind {
            VarKind::Any => !self.occurs(id, to),
            VarKind::Int => self.is_numeric(to),
            VarKind::Float => self.is_float(to),
            VarKind::Str => self.is_text_ref(to),
        };
        if fits {
            self.set_bound(i, to);
        }
        fits
    }

    /// False only when two array lengths are both known and differ.
    fn same_length(&mut self, n: crate::types::Written, m: crate::types::Written) -> bool {
        let usize_ty = self.prim(Prim::Usize);
        self.b.same_arg(n, m, usize_ty)
    }

    /// Unifies the `index`-th arguments of two calls of the type-building
    /// `fn` `def`. A value is compared by what it is, never by where it
    /// is written; a type is a value too, so a value argument that is a
    /// type meets a type argument. Each pair is matched by name, so a new
    /// kind of argument must say how it compares.
    fn same_type_arg(&mut self, def: DefId, index: usize, p: &TyArg, q: &TyArg) -> bool {
        match (p, q) {
            (TyArg::Ty(p), TyArg::Ty(q)) => self.unify(*p, *q),
            (TyArg::Value(p), TyArg::Value(q)) => {
                let ty = self.b.arg_ty(def, index);
                self.b.same_arg(*p, *q, ty)
            }
            (TyArg::Ty(t), TyArg::Value(w)) | (TyArg::Value(w), TyArg::Ty(t)) => {
                let ty = self.b.arg_ty(def, index);
                match self.b.arg_value(*w, ty) {
                    ArgValue::Known(value) => match *value.value() {
                        Value::Type(u) => self.unify(*t, u),
                        _ => false,
                    },
                    ArgValue::Param(..) => false,
                    ArgValue::Unknown => true,
                }
            }
            (TyArg::Region(_), TyArg::Region(_)) => true,
            // An inferred call's placeholder, as in `Pair(_, _)` from a
            // literal, which fills each parameter with a variable, a
            // lifetime's too.
            (TyArg::Ty(t), TyArg::Region(_)) | (TyArg::Region(_), TyArg::Ty(t)) => {
                let t = self.shallow(*t);
                matches!(
                    self.kind(t),
                    TyKind::Var(_) | TyKind::Unknown | TyKind::Error
                )
            }
            (TyArg::Value(_), TyArg::Region(_)) | (TyArg::Region(_), TyArg::Value(_)) => false,
        }
    }

    /// Binds the unbound variable `id` to the error type `error`, whatever
    /// its kind.
    fn bind_error(&mut self, id: u32, error: TyId) -> bool {
        if let Some(i) = self.var(id) {
            self.set_bound(i, error);
        }
        true
    }

    /// Binds the variable in `slot`, noting it while a probe runs.
    fn set_bound(&mut self, slot: usize, to: TyId) {
        self.vars[slot].bound = Some(to);
        if self.probing > 0 {
            self.trail.push(slot);
        }
    }

    /// Joins two unbound variables, keeping the narrower kind.
    fn join_vars(&mut self, x: u32, a: TyId, y: u32, b: TyId) -> bool {
        let (Some(i), Some(j)) = (self.var(x), self.var(y)) else {
            return false;
        };
        let (kx, ky) = (self.vars[i].kind, self.vars[j].kind);
        let narrower = match (kx, ky) {
            (VarKind::Any, _) => Some((i, b)),
            (_, VarKind::Any) => Some((j, a)),
            (k1, k2) if k1 == k2 => Some((i, b)),
            // An integer literal fits a float.
            (VarKind::Int, VarKind::Float) => Some((i, b)),
            (VarKind::Float, VarKind::Int) => Some((j, a)),
            _ => None,
        };
        match narrower {
            Some((slot, to)) => {
                self.set_bound(slot, to);
                true
            }
            None => false,
        }
    }

    /// True if `ty` holds a type already reported, or one stage 3a doesn't
    /// know: a mismatch with it would only repeat an earlier problem.
    fn has_error(&mut self, ty: TyId) -> bool {
        match self.b.table.kind(ty) {
            TyKind::Prim(_) | TyKind::Named(_) => return false,
            _ => {}
        }
        match self.kind(ty) {
            TyKind::Error | TyKind::Unknown => true,
            kind => super::eval_children(&kind)
                .into_iter()
                .any(|t| self.has_error(t)),
        }
    }

    fn occurs(&mut self, id: u32, ty: TyId) -> bool {
        let ty = self.shallow(ty);
        match self.kind(ty) {
            TyKind::Var(other) => other == id,
            kind => super::eval_children(&kind)
                .into_iter()
                .any(|t| self.occurs(id, t)),
        }
    }

    fn is_numeric(&mut self, ty: TyId) -> bool {
        matches!(*self.b.table.kind(ty), TyKind::Prim(p) if p.is_int() || p.is_float())
    }

    fn is_float(&mut self, ty: TyId) -> bool {
        matches!(*self.b.table.kind(ty), TyKind::Prim(p) if p.is_float())
    }

    fn is_text_ref(&mut self, ty: TyId) -> bool {
        match self.kind(ty) {
            TyKind::Ref {
                mutable: false,
                inner,
                ..
            } => matches!(self.kind(inner), TyKind::Prim(Prim::Utf8 | Prim::Utf16)),
            _ => false,
        }
    }

    /// Checks that `found` is `expected`, allowing the coercions Rust
    /// allows here: `&mut T` to `&T`, `&[N]T` to `&[]T`, `gc T` to
    /// `weak gc T`, and a `fn` where a `proc` is expected; and a pointer to
    /// a value as the same pointer to a view of it. Reports a mismatch at
    /// `span`.
    fn coerce(&mut self, found: TyId, expected: TyId, span: Span) {
        let coercing = self.coercing.take();
        if self.coerces(found, expected) {
            if let Some((source, object)) = self.pending_dyn.take() {
                self.want_dyn(coercing, source, (expected, object), span);
            }
            // A view's warnings.
            self.report_view_notes(span);
            return;
        }
        if self.report_view_notes(span) {
            return;
        }
        let expected = self.resolve(expected);
        let found = self.resolve(found);
        if self.has_error(expected) || self.has_error(found) {
            return;
        }
        self.b.errors.push(AirError::TypeMismatch {
            file: self.file,
            span,
            expected: self.b.table.display(self.b.program, expected),
            found: self.b.table.display(self.b.program, found),
        });
    }

    fn coerces(&mut self, found: TyId, expected: TyId) -> bool {
        self.view_notes.clear();
        self.pending_dyn = None;
        let f = self.shallow(found);
        let e = self.shallow(expected);
        let (kf, ke) = (self.kind(f), self.kind(e));
        // A pointer to a value as the same pointer to a view of it.
        if let Some((x, y)) = view::same_pointer(&kf, &ke)
            && let Some(ok) = self.view_conversion(x, y)
        {
            return ok;
        }
        // A named record as a structural one, or the other way round.
        if let Some(ok) = self.record_conversion(f, e) {
            return ok;
        }
        match (kf, ke) {
            (
                TyKind::Ref {
                    mutable: true,
                    inner: x,
                    ..
                },
                TyKind::Ref {
                    mutable: false,
                    inner: y,
                    ..
                },
            ) => self.coerces_inner(x, y),
            (
                TyKind::Ref {
                    mutable: m1,
                    inner: x,
                    ..
                },
                TyKind::Ref {
                    mutable: m2,
                    inner: y,
                    ..
                },
            ) if m1 == m2 => self.coerces_inner(x, y),
            (
                TyKind::Pointer {
                    kind: PointerKind::Gc,
                    inner: x,
                },
                TyKind::Pointer {
                    kind: PointerKind::WeakGc,
                    inner: y,
                },
            ) => self.unify(x, y),
            // A `fn` where a `proc` goes, and either where an `unsafe proc`
            // goes; never the other way (Q17.4).
            (
                TyKind::Routine {
                    kind: k1,
                    params: p1,
                    ret: r1,
                },
                TyKind::Routine {
                    kind: k2,
                    params: p2,
                    ret: r2,
                },
            ) if routine_rank(k1) < routine_rank(k2) => {
                p1.len() == p2.len()
                    && p1.iter().zip(p2).all(|(p, q)| self.unify(*p, q))
                    && self.unify(r1, r2)
            }
            _ => self.unify(f, e),
        }
    }

    /// Behind a reference: `[N]T` coerces to `[]T`.
    fn coerces_inner(&mut self, found: TyId, expected: TyId) -> bool {
        let f = self.shallow(found);
        let e = self.shallow(expected);
        match (self.kind(f), self.kind(e)) {
            (TyKind::Array { elem: x, .. }, TyKind::Slice(y)) => self.unify(x, y),
            // A value seen as a trait object: its `impl`s are checked once
            // inference is done (`want_dyn`), when a value whose type is
            // still a variable has one.
            (found_kind, TyKind::Dyn(_)) if !matches!(found_kind, TyKind::Dyn(_)) => {
                self.pending_dyn = Some((f, e));
                true
            }
            _ => self.unify(f, e),
        }
    }

    // ---- Bodies ----

    fn routine(&mut self, body: ExprId) {
        let hir = &self.b.program.file(self.file).hir;
        let ItemKind::Routine(routine) = hir.item(self.def.item).kind else {
            return;
        };
        let sig = self.b.table.routines[&self.def].clone();
        let params = self.b.program.file(self.file).hir.list(routine.params);
        for (i, param) in params.iter().enumerate() {
            match param.kind {
                ParamKind::Value { pat, .. } => {
                    self.param_pats.insert(pat, crate::program::to_index(i));
                }
                ParamKind::SelfShort(_) | ParamKind::SelfTyped(_) => self.has_self = true,
                _ => {}
            }
        }
        if sig.kind == RoutineKind::Fn {
            self.pure = Some("fn");
        }
        for (param, ps) in params.iter().zip(&sig.params) {
            if let (ParamKind::Value { pat, .. }, ParamSig::Value(ty)) = (param.kind, ps) {
                let ty = self.self_in(*ty);
                self.pattern(pat, ty);
            }
        }
        self.ret = self.self_in(sig.ret);
        if self.has_self {
            let self_ty = self.self_value();
            self.b.table.self_types.insert(self.def, self_ty);
        }
        let ret = self.ret;
        let found = self.expr(body, Some(ret));
        let span = self.b.program.file(self.file).hir.expr(body).span;
        // A body that ends without a tail gives `()`; a block that diverges
        // gives `never`, which fits.
        self.coercing = Some(body);
        self.coerce(found, ret, self.tail_span(body).unwrap_or(span));
        self.finish();
    }

    fn const_value(&mut self, value: ExprId, ty: Option<cyallo_hir::TypeId>) {
        self.pure = Some("const");
        let expected = ty.map(|t| self.b.ty(self.file, t));
        let found = self.expr(value, expected);
        if let Some(expected) = expected {
            let span = self.b.program.file(self.file).hir.expr(value).span;
            self.coercing = Some(value);
            self.coerce(found, expected, span);
        }
        let resolved = self.resolve(found);
        self.b.table.const_types.insert(self.def, resolved);
        self.finish();
    }

    /// An expression written in a type, checked as a value of type
    /// `expected` (Q44.8).
    fn anon(&mut self, expr: ExprId, expected: TyId) {
        self.pure = Some("const");
        let found = self.expr(expr, Some(expected));
        let span = self.b.program.file(self.file).hir.expr(expr).span;
        self.coercing = Some(expr);
        self.coerce(found, expected, span);
        self.finish();
    }

    /// `Self` in a method's signature: the `impl`'s self type.
    fn self_in(&mut self, ty: TyId) -> TyId {
        let Some(self_ty) = self.self_ty else {
            return ty;
        };
        self.replace_self(ty, self_ty, 0)
    }

    fn replace_self(&mut self, ty: TyId, self_ty: TyId, depth: u32) -> TyId {
        if depth > crate::types::MAX_NESTING {
            return ty;
        }
        if self.kind(ty) == TyKind::SelfTy {
            return self_ty;
        }
        self.map(ty, &mut |c, t| Some(c.replace_self(t, self_ty, depth + 1)))
    }

    /// The span of a block's tail, for a mismatch in what it gives.
    fn tail_span(&self, block: ExprId) -> Option<Span> {
        let hir = &self.b.program.file(self.file).hir;
        match hir.expr(block).kind {
            ExprKind::Block {
                tail: Some(tail), ..
            } => Some(hir.expr(tail).span),
            _ => None,
        }
    }

    /// Resolves and records every type, and reports what only the end can
    /// tell: a literal that doesn't fit, and a `let` whose type nothing
    /// fixed.
    fn finish(&mut self) {
        self.check_bounds();
        self.finish_purity();
        for (expr, ty) in std::mem::take(&mut self.exprs) {
            let ty = self.resolve(ty);
            let count = self.b.program.file(self.file).hir.exprs().len();
            self.b.table.set_expr_type(self.file, count, expr, ty);
            self.record_copy(ty);
            // What a type value names, for code run while checking.
            if matches!(self.kind(ty), TyKind::Prim(Prim::Type | Prim::Constraint))
                && let Some(denoted) = self.b.expr_type(self.file, expr)
            {
                self.b.table.denoted.insert((self.file, expr), denoted);
            }
        }
        for (expr, ty) in std::mem::take(&mut self.inits) {
            let ty = self.resolve(ty);
            self.b.table.init_args.insert((self.file, expr), ty);
        }
        for (pat, ty) in self.locals.clone() {
            let ty = self.resolve(ty);
            self.b.table.local_types.insert((self.file, pat), ty);
            self.record_copy(ty);
        }
        if let Some(&ty) = self.b.table.self_types.get(&self.def) {
            let ty = self.resolve(ty);
            self.b.table.self_types.insert(self.def, ty);
            self.record_copy(ty);
        }
        for (span, ty, negative) in std::mem::take(&mut self.literals) {
            let ty = self.resolve(ty);
            if let TyKind::Prim(name) = self.kind(ty) {
                let program = self.b.program;
                if !int_fits(literal_text(program, self.file, span), negative, name) {
                    self.b.errors.push(AirError::LiteralTooLarge {
                        file: self.file,
                        span,
                        ty: name.to_string(),
                    });
                }
            }
        }
        for (span, ty, value) in std::mem::take(&mut self.const_uses) {
            let ty = self.resolve(ty);
            if let TyKind::Prim(name) = self.kind(ty)
                && !value_fits(&value, name)
            {
                self.b.errors.push(AirError::ConstTooLarge {
                    file: self.file,
                    span,
                    value,
                    ty: name.to_string(),
                });
            }
        }
        if !self.incomplete {
            for (pat, span) in std::mem::take(&mut self.lets) {
                let Some(&ty) = self.locals.get(&pat) else {
                    continue;
                };
                let ty = self.resolve(ty);
                if matches!(self.kind(ty), TyKind::Literal(_)) {
                    self.b.errors.push(AirError::UnfixedLiteral {
                        file: self.file,
                        span,
                    });
                }
            }
        }
    }

    // ---- Expressions ----

    /// The type of `expr`, with `expected` as a hint. The caller checks it
    /// against what it needs.
    fn expr(&mut self, expr: ExprId, expected: Option<TyId>) -> TyId {
        let ty = self.expr_kind(expr, expected);
        self.exprs.push((expr, ty));
        ty
    }

    /// Checks `expr` against `expected`, reporting a mismatch.
    fn expect(&mut self, expr: ExprId, expected: TyId) -> TyId {
        let found = self.expr(expr, Some(expected));
        let span = self.b.program.file(self.file).hir.expr(expr).span;
        self.coercing = Some(expr);
        self.coerce(found, expected, span);
        found
    }

    /// A block's statements and tail; a labeled block is a target of
    /// `break`.
    fn block_body(
        &mut self,
        expr: ExprId,
        stmts: cyallo_hir::hir::List<cyallo_hir::StmtId>,
        tail: Option<ExprId>,
        label: Option<cyallo_hir::hir::Label>,
        expected: Option<TyId>,
    ) -> TyId {
        if label.is_some() {
            let ty = expected.unwrap_or_else(|| self.fresh(VarKind::Any));
            self.loops.insert(
                expr,
                LoopTy {
                    ty,
                    left: false,
                    generated: false,
                },
            );
        }
        let diverges = self.stmts(stmts);
        let ty = match tail {
            Some(tail) => self.expr(tail, expected),
            None if diverges => self.prim(Prim::Never),
            None => self.unit(),
        };
        if label.is_some() {
            let loop_ty = self.loops[&expr].ty;
            let span = self.span(expr);
            self.coerce(ty, loop_ty, span);
            return loop_ty;
        }
        ty
    }

    fn span(&self, expr: ExprId) -> Span {
        self.b.program.file(self.file).hir.expr(expr).span
    }

    fn expr_kind(&mut self, expr: ExprId, expected: Option<TyId>) -> TyId {
        let node = *self.b.program.file(self.file).hir.expr(expr);
        match node.kind {
            ExprKind::Error => self.intern(TyKind::Error),
            ExprKind::Lit(kind) => self.literal(expr, kind, false, expected),
            ExprKind::Path(path) => self.path(expr, path, expected),
            ExprKind::Generated(local) => match self.generated.get(&local.number()) {
                Some(&ty) => ty,
                // A `$` in an expression checked on its own, as a `const`
                // argument is: the value piped in, which its `let` isn't
                // part of.
                None => match self.b.program.file(self.file).hir.piped_value(local) {
                    Some(piped) => self.expr(piped, expected),
                    None => self.unknown(),
                },
            },
            ExprKind::Underscore => self.fresh(VarKind::Any),
            ExprKind::Paren(inner) => self.expr(inner, expected),
            ExprKind::Tuple(items) => {
                let items = self.list(items);
                let hints = match expected.map(|e| self.shallow(e)).map(|e| self.kind(e)) {
                    Some(TyKind::Tuple(h)) if h.len() == items.len() => h,
                    _ => Vec::new(),
                };
                let tys = items
                    .iter()
                    .enumerate()
                    .map(|(i, &e)| self.expr(e, hints.get(i).copied()))
                    .collect();
                self.intern(TyKind::Tuple(tys))
            }
            ExprKind::Array(items) => {
                let items = self.list(items);
                let elem = match expected.map(|e| self.shallow(e)).map(|e| self.kind(e)) {
                    Some(TyKind::Array { elem, .. } | TyKind::Slice(elem)) => elem,
                    _ => self.fresh(VarKind::Any),
                };
                for &item in items {
                    self.expect(item, elem);
                }
                let len = super::Written::Count(crate::program::to_index(items.len()));
                self.intern(TyKind::Array { elem, len })
            }
            ExprKind::Repeat { value, count } => {
                let elem = match expected.map(|e| self.shallow(e)).map(|e| self.kind(e)) {
                    Some(TyKind::Array { elem, .. }) => elem,
                    _ => self.fresh(VarKind::Any),
                };
                self.expect(value, elem);
                let usize = self.prim(Prim::Usize);
                self.expect(count, usize);
                self.intern(TyKind::Array {
                    elem,
                    len: super::Written::Expr(self.file, count),
                })
            }
            ExprKind::AnonLiteral { fields, rest } => {
                self.literal_fields(expr, None, fields, rest, expected)
            }
            ExprKind::TypedLiteral { path, fields, rest } => {
                let ty = self.literal_type(expr, path);
                self.literal_fields(expr, ty, fields, rest, expected)
            }
            ExprKind::Unary { op, operand } => self.unary(expr, op, operand, expected),
            ExprKind::Alloc { kind, value } => {
                self.note_alloc(expr);
                let hint = match expected.map(|e| self.shallow(e)).map(|e| self.kind(e)) {
                    Some(TyKind::Pointer { inner, .. }) => Some(inner),
                    _ => None,
                };
                let inner = self.expr(value, hint);
                let kind = match kind {
                    AllocKind::Gc => PointerKind::Gc,
                    AllocKind::Rc => PointerKind::Rc,
                    AllocKind::FrozenGc => PointerKind::FrozenGc,
                };
                self.intern(TyKind::Pointer { kind, inner })
            }
            ExprKind::Binary { first, rest } => self.binary(first, rest, expected),
            ExprKind::Assign { op, place, value } => {
                self.writing_field = matches!(
                    self.b.program.file(self.file).hir.expr(place).kind,
                    ExprKind::Field { .. }
                );
                let target = self.expr(place, None);
                self.check_frozen_write(place);
                if op == cyallo_hir::hir::AssignOp::Assign {
                    self.expect(value, target);
                } else {
                    let found = self.expr(value, Some(target));
                    self.compound_assign(expr, op, target, found);
                }
                self.unit()
            }
            ExprKind::Cast { kind, value, ty } => {
                let target = self.b.ty(self.file, ty);
                let from = self.expr(value, None);
                match kind {
                    CastKind::As => {
                        self.cast(expr, from, target);
                        target
                    }
                    // `v as? T` gives an `Option(T)`.
                    CastKind::Checked => {
                        self.downcast(expr, from, target);
                        self.option_of(target)
                    }
                }
            }
            ExprKind::Call { callee, args } => self.call(expr, callee, args, expected),
            ExprKind::MethodCall {
                receiver,
                method,
                args,
                ..
            } => {
                let recv = self.expr(receiver, None);
                let args = self.list(args);
                self.method_call(expr, receiver, recv, method.name, args, expected)
            }
            ExprKind::Closure(closure) => self.closure(closure, expected),
            ExprKind::ListInit {
                target,
                elements,
                count,
            } => self.list_init(expr, target, elements, count, expected),
            ExprKind::ObjectInit {
                target,
                fields,
                rest,
            } => self.fields_init(expr, target, fields, rest, expected),
            ExprKind::Delete(place) => self.delete(expr, place),
            ExprKind::Instantiate { .. } | ExprKind::Specialize { .. } => self.unknown(),
            ExprKind::Field { base, name } => {
                // Taken first, so a field read in `base` isn't a write.
                let writing = std::mem::take(&mut self.writing_field);
                let base_ty = self.expr(base, None);
                self.note_through(expr, base_ty, None);
                self.field(expr, base_ty, name.name, writing)
            }
            ExprKind::TupleIndex { base, index, .. } => {
                let base_ty = self.expr(base, None);
                let base_ty = self.deref_all(base_ty);
                match self.kind(base_ty) {
                    TyKind::Tuple(items) => match items.get(index as usize) {
                        Some(&ty) => ty,
                        None => self.no_field(expr, base_ty, &index.to_string()),
                    },
                    TyKind::Var(_) | TyKind::Unknown | TyKind::Error => self.unknown(),
                    _ => self.no_field(expr, base_ty, &index.to_string()),
                }
            }
            ExprKind::Index { base, index } => {
                let base_ty = self.expr(base, None);
                let base_ty = self.fix_text(base_ty);
                let base_ty = self.deref_all(base_ty);
                match self.kind(base_ty) {
                    TyKind::Array { elem, .. } | TyKind::Slice(elem) => {
                        let index_ty = self.expr(index, None);
                        let shallow = self.shallow(index_ty);
                        if matches!(self.kind(shallow), TyKind::Named(_) | TyKind::Apply { .. }) {
                            // By a range: through `Index`, as the slice an
                            // array is seen as.
                            let slice = self.intern(TyKind::Slice(elem));
                            self.want_operator(expr, "Index", slice, Some(index_ty));
                            match self.operator_output("Index", slice, Some(index_ty)) {
                                Some(out) => out,
                                None => {
                                    let shown = self.b.table.display(self.b.program, slice);
                                    self.bad_operand_text(expr, "[]", &shown)
                                }
                            }
                        } else {
                            let usize = self.prim(Prim::Usize);
                            let span = self.span(index);
                            self.coerce(index_ty, usize, span);
                            elem
                        }
                    }
                    TyKind::Var(_) | TyKind::Unknown | TyKind::Error => {
                        self.expr(index, None);
                        self.unknown()
                    }
                    _ => {
                        let index_ty = self.expr(index, None);
                        self.want_operator(expr, "Index", base_ty, Some(index_ty));
                        match self.operator_output("Index", base_ty, Some(index_ty)) {
                            Some(out) => {
                                let span = self.span(expr);
                                self.note_operator(span, "[]", base_ty);
                                out
                            }
                            None => {
                                let resolved = self.resolve(base_ty);
                                let ty = self.b.table.display(self.b.program, resolved);
                                self.bad_operand_text(expr, "[]", &ty)
                            }
                        }
                    }
                }
            }
            ExprKind::If { arms, otherwise } => {
                let arms = self.b.program.file(self.file).hir.list(arms);
                let result = match (otherwise, expected) {
                    (None, _) => self.unit(),
                    (Some(_), Some(e)) => e,
                    (Some(_), None) => self.fresh(VarKind::Any),
                };
                for arm in arms {
                    self.condition(arm.cond);
                    self.expect(arm.then, result);
                }
                if let Some(otherwise) = otherwise {
                    self.expect(otherwise, result);
                }
                result
            }
            ExprKind::Let { pat, scrutinee } => {
                let ty = self.expr(scrutinee, None);
                self.pattern(pat, ty);
                self.prim(Prim::Bool)
            }
            ExprKind::Match { scrutinee, arms } => {
                let scrutinee_ty = self.expr(scrutinee, None);
                let arms = self.b.program.file(self.file).hir.list(arms);
                let shapes: Vec<(PatId, bool)> =
                    arms.iter().map(|a| (a.pat, a.guard.is_some())).collect();
                self.check_match_grows(expr, scrutinee_ty, &shapes);
                let result = expected.unwrap_or_else(|| self.fresh(VarKind::Any));
                for arm in arms {
                    self.pattern(arm.pat, scrutinee_ty);
                    if let Some(guard) = arm.guard {
                        self.condition(guard);
                    }
                    self.expect(arm.body, result);
                }
                if arms.is_empty() {
                    return self.prim(Prim::Never);
                }
                result
            }
            ExprKind::Block {
                stmts,
                tail,
                label,
                safety,
            } => {
                let is_unsafe = safety == cyallo_hir::hir::Safety::Unsafe;
                // The parser reports one in a `fn` or `const` (Q17.7).
                if is_unsafe {
                    self.unsafe_depth += 1;
                }
                let ty = self.block_body(expr, stmts, tail, label, expected);
                if is_unsafe {
                    self.unsafe_depth -= 1;
                }
                ty
            }
            ExprKind::Loop { body, .. } => {
                let generated = node.desugaring.is_some();
                let ty = match (generated, expected) {
                    (true, _) => self.unit(),
                    (false, Some(e)) => e,
                    (false, None) => self.fresh(VarKind::Any),
                };
                self.loops.insert(
                    expr,
                    LoopTy {
                        ty,
                        left: false,
                        generated,
                    },
                );
                let unit = self.unit();
                self.expect(body, unit);
                if generated || self.loops[&expr].left {
                    ty
                } else {
                    self.prim(Prim::Never)
                }
            }
            ExprKind::Break { value, .. } => {
                let target = self.cx.jumps.targets.get(&(self.file, expr)).copied();
                match target.and_then(|t| self.loops.get(&t).copied().map(|l| (t, l))) {
                    Some((target, l)) => {
                        self.loops.insert(target, LoopTy { left: true, ..l });
                        match value {
                            Some(value) if l.generated => {
                                self.expr(value, None);
                            }
                            Some(value) => {
                                self.expect(value, l.ty);
                            }
                            None => {
                                let unit = self.unit();
                                let span = self.span(expr);
                                self.coerce(unit, l.ty, span);
                            }
                        }
                    }
                    None => {
                        if let Some(value) = value {
                            self.expr(value, None);
                        }
                    }
                }
                self.prim(Prim::Never)
            }
            ExprKind::Continue { .. } => self.prim(Prim::Never),
            ExprKind::Return(value) => {
                let ret = self.ret;
                match value {
                    Some(value) => {
                        self.expect(value, ret);
                    }
                    None => {
                        let unit = self.unit();
                        let span = self.span(expr);
                        self.coerce(unit, ret, span);
                    }
                }
                self.prim(Prim::Never)
            }
            ExprKind::Type(t) => {
                let ty = self.b.ty(self.file, t);
                let prim = self.type_or_constraint(ty);
                self.prim(prim)
            }
        }
    }

    /// The expressions of `list`, for the program's lifetime, so they can
    /// be walked while the checker changes.
    fn list(&self, list: cyallo_hir::hir::List<ExprId>) -> &'b [ExprId] {
        self.b.program.file(self.file).hir.list(list)
    }

    /// An `if` condition or a guard: `bool`, or a `let` chain.
    fn condition(&mut self, cond: ExprId) {
        let bool_ = self.prim(Prim::Bool);
        self.expect(cond, bool_);
    }

    /// The statements of a block. True if one of them always diverges.
    fn stmts(&mut self, stmts: cyallo_hir::hir::List<cyallo_hir::StmtId>) -> bool {
        let ids = self.b.program.file(self.file).hir.list(stmts);
        let mut diverges = false;
        for &id in ids {
            let stmt = *self.b.program.file(self.file).hir.stmt(id);
            match stmt.kind {
                StmtKind::Let {
                    pat,
                    ty,
                    init,
                    otherwise,
                } => {
                    let annotated = ty.map(|t| self.b.ty(self.file, t));
                    let ty = match (annotated, init) {
                        (Some(t), Some(init)) => {
                            self.expect(init, t);
                            t
                        }
                        (Some(t), None) => t,
                        (None, Some(init)) => self.expr(init, None),
                        (None, None) => self.fresh(VarKind::Any),
                    };
                    self.pattern(pat, ty);
                    // `let g = f;` with `f` given: `g` is given too.
                    if let Some(init) = init {
                        self.alias_given(pat, init);
                    }
                    // Like Zig's `var`, a mutable variable needs a type; an
                    // immutable one is a constant, and its literal may stay
                    // a literal (Q26.3).
                    let node = *self.b.program.file(self.file).hir.pat(pat);
                    if annotated.is_none()
                        && matches!(
                            node.kind,
                            PatKind::Binding {
                                mode: cyallo_hir::hir::BindingMode::ValueMut,
                                ..
                            }
                        )
                    {
                        self.lets.push((pat, node.span));
                    }
                    if let Some(otherwise) = otherwise {
                        let never = self.prim(Prim::Never);
                        self.expect(otherwise, never);
                    }
                }
                StmtKind::Expr { expr, semi } => {
                    let ty = self.expr(expr, None);
                    let ty = self.shallow(ty);
                    if self.kind(ty) == TyKind::Prim(Prim::Never) {
                        diverges = true;
                    }
                    // A block-like expression without `;` must give `()`.
                    if !semi && !matches!(self.kind(ty), TyKind::Prim(Prim::Never)) {
                        let unit = self.unit();
                        let span = self.span(expr);
                        self.coerce(ty, unit, span);
                    }
                }
                StmtKind::Item(_) | StmtKind::Empty | StmtKind::Error => {}
            }
        }
        diverges
    }

    /// A literal's type. `negative` is set for the operand of a `-`.
    fn literal(
        &mut self,
        expr: ExprId,
        kind: LitKind,
        negative: bool,
        expected: Option<TyId>,
    ) -> TyId {
        match kind {
            LitKind::Bool(_) => self.prim(Prim::Bool),
            LitKind::Char => self.prim(Prim::Char),
            LitKind::Byte => self.prim(Prim::U8),
            LitKind::ByteStr => {
                let u8_ = self.prim(Prim::U8);
                let slice = self.intern(TyKind::Slice(u8_));
                self.intern(TyKind::Ref {
                    region: Region::Elided,
                    mutable: false,
                    inner: slice,
                })
            }
            LitKind::Str => {
                let var = self.fresh(VarKind::Str);
                if let Some(e) = expected {
                    let e = self.shallow(e);
                    if self.is_text_ref(e) {
                        self.unify(var, e);
                    }
                }
                var
            }
            LitKind::Int | LitKind::Float => {
                let span = self.span(expr);
                let program = self.b.program;
                let ty = match suffix(literal_text(program, self.file, span)) {
                    Some(name) => self.prim(name),
                    None if kind == LitKind::Int => self.fresh(VarKind::Int),
                    None => self.fresh(VarKind::Float),
                };
                if kind == LitKind::Int {
                    self.literals.push((span, ty, negative));
                }
                ty
            }
        }
    }

    /// A path in expression position.
    fn path(&mut self, expr: ExprId, path: PathRef, expected: Option<TyId>) -> TyId {
        if let PathRef::Lang(item) = path {
            return match self.cx.lang.get(item) {
                Some(LangTarget::Variant { def, index }) => self.variant(def, index, expected),
                _ => self.unknown(),
            };
        }
        let Some(&res) = self.b.resolution.exprs.get(&(self.file, expr)) else {
            return self.intern(TyKind::Error);
        };
        // `Point::new`, `i32::make` or `Self::new`: an associated item,
        // found through `impl`s and traits.
        if let PathRef::Written(path) = path
            && self.b.program.file(self.file).hir.list(path.segments).len() > 1
            && matches!(
                res,
                Res::Primitive(_) | Res::SelfType | Res::Deferred { .. }
            )
        {
            return self.associated(expr, expected);
        }
        self.res(Some(expr), res, expected)
    }

    fn res(&mut self, at: Option<ExprId>, res: Res, expected: Option<TyId>) -> TyId {
        match res {
            Res::Local(Local::Binding { file, pat }) if file == self.file => {
                match self.locals.get(&pat) {
                    Some(&ty) => ty,
                    None => self.unknown(),
                }
            }
            Res::Local(Local::ConstParam { def, index }) if def == self.def => {
                match self.b.table.routines[&def].params.get(index as usize) {
                    Some(ParamSig::Const { ty, is_type, .. }) => {
                        if *is_type {
                            self.prim(Prim::Type)
                        } else {
                            *ty
                        }
                    }
                    _ => self.unknown(),
                }
            }
            Res::Local(Local::GenericParam { def, index }) => {
                if self.b.generic_is_type(def, index) {
                    self.prim(Prim::Type)
                } else {
                    match self
                        .b
                        .table
                        .routines
                        .get(&def)
                        .and_then(|s| s.generics.get(index as usize))
                    {
                        Some(super::GenericSig::Type { bound: Some(b), .. }) => *b,
                        _ => self.unknown(),
                    }
                }
            }
            Res::SelfValue => self.self_value(),
            Res::Primitive(_) | Res::SelfType => self.prim(Prim::Type),
            Res::Def(def) => self.def_value(at, def),
            Res::Variant { def, index } => self.variant(def, index, expected),
            _ => self.unknown(),
        }
    }

    /// The type of `self` in a method.
    fn self_value(&mut self) -> TyId {
        let Some(self_ty) = self.self_ty else {
            return self.unknown();
        };
        let sig = self.b.table.routines.get(&self.def).cloned();
        match sig.and_then(|s| s.params.first().cloned()) {
            Some(ParamSig::SelfShort(SelfMode::Value)) => self_ty,
            Some(ParamSig::SelfShort(mode)) => self.intern(TyKind::Ref {
                region: Region::Elided,
                mutable: mode == SelfMode::RefMut,
                inner: self_ty,
            }),
            Some(ParamSig::SelfTyped(ty)) => self.self_in(ty),
            _ => self.unknown(),
        }
    }

    /// Notes that the use at `span` gives the untyped integer `const` `def`
    /// the type `ty`, to check its value fits once the type is known.
    fn check_const_use(&mut self, span: Span, ty: TyId, def: DefId) {
        // Evaluated now, if it isn't yet, with this body paused (Q44.2).
        if let Some(Value::Int { value, .. }) = self.b.const_value(def) {
            self.const_uses.push((span, ty, value));
        }
    }

    /// A pattern that names a value, such as a `const`, matched against `ty`.
    fn value_pattern(&mut self, span: Span, res: Res, ty: TyId) {
        let found = self.res(None, res, Some(ty));
        // Only an untyped `const` is still a variable here; a typed one has
        // its type already, and `coerce` reports a mismatch.
        if let Res::Def(def) = res
            && matches!(self.kind(found), TyKind::Var(_))
        {
            self.check_const_use(span, found, def);
        }
        self.coerce(found, ty, span);
    }

    /// The value an item names: a routine, or a `const`.
    fn def_value(&mut self, at: Option<ExprId>, def: DefId) -> TyId {
        match self.b.program.file(def.file).hir.item(def.item).kind {
            ItemKind::Routine(_) => {
                let Some(sig) = self.b.table.routines.get(&def).cloned() else {
                    return self.unknown();
                };
                if sig.builds_type {
                    return sig.ret;
                }
                let (params, ret) = self.instantiate(at, def, &sig);
                self.intern(TyKind::Routine {
                    kind: sig.kind,
                    params,
                    ret,
                })
            }
            ItemKind::Const { ty, .. } => match self.b.const_class(def) {
                ConstClass::Value => match ty {
                    Some(t) => self.b.ty(def.file, t),
                    None => match self.b.table.const_types.get(&def).copied() {
                        // A literal nothing fixed stays a literal at each
                        // use (Q26.3): `const N = 1;` fits any integer type.
                        Some(t) => match self.kind(t) {
                            TyKind::Literal(LitTy::Int) => {
                                let var = self.fresh(VarKind::Int);
                                if let Some(at) = at {
                                    let span = self.span(at);
                                    self.check_const_use(span, var, def);
                                }
                                var
                            }
                            TyKind::Literal(LitTy::Float) => self.fresh(VarKind::Float),
                            _ => t,
                        },
                        None => self.unknown(),
                    },
                },
                ConstClass::Nominal(_) => {
                    let named = self.intern(TyKind::Named(def));
                    let prim = self.type_or_constraint(named);
                    self.prim(prim)
                }
                ConstClass::Alias(ty) => {
                    let prim = self.type_or_constraint(ty);
                    self.prim(prim)
                }
                ConstClass::Computed => self.prim(Prim::Type),
            },
            _ => self.unknown(),
        }
    }

    /// `constraint` if the type value `ty` is a bound: a trait, a sum of
    /// them, `?Sized`, or what a `fn` returning `constraint` builds
    /// (Q42.2); `type` otherwise.
    fn type_or_constraint(&mut self, ty: TyId) -> Prim {
        let constraint = match self.kind(ty) {
            TyKind::Bounds(_) | TyKind::Maybe(_) => true,
            TyKind::Named(def) => {
                self.b.const_class(def) == ConstClass::Nominal(super::NominalKind::Trait)
            }
            TyKind::Inline(file, t) => matches!(
                self.b.program.file(file).hir.ty(t).kind,
                cyallo_hir::hir::TypeKind::Trait { .. }
            ),
            TyKind::Apply { def, .. } => self
                .b
                .table
                .routines
                .get(&def)
                .is_some_and(|s| self.b.table.kind(s.ret) == &TyKind::Prim(Prim::Constraint)),
            TyKind::Constrained { base, .. } => self.type_or_constraint(base) == Prim::Constraint,
            _ => false,
        };
        if constraint {
            Prim::Constraint
        } else {
            Prim::Type
        }
    }

    /// A routine's parameter and return types, with each generic type
    /// parameter replaced by a fresh variable: a new instance per use. Its
    /// bounds are checked at the end of the body, once inference is done.
    fn instantiate(
        &mut self,
        at: Option<ExprId>,
        def: DefId,
        sig: &super::RoutineSig,
    ) -> (Vec<TyId>, TyId) {
        let mut fresh: HashMap<u32, TyId> = HashMap::default();
        for (i, g) in sig.generics.iter().enumerate() {
            if let super::GenericSig::Type { is_type: true, .. } = g {
                let var = self.fresh(VarKind::Any);
                fresh.insert(crate::program::to_index(i), var);
            }
        }
        for (i, g) in sig.generics.iter().enumerate() {
            if let super::GenericSig::Type {
                is_type: true,
                bound,
                name,
            } = g
                && let Some(&var) = fresh.get(&crate::program::to_index(i))
                && let Some(expr) = at
            {
                let bound = bound.map(|b| self.generic_in(b, def, &fresh, 0));
                self.bound_checks.push(BoundCheck {
                    expr,
                    of: super::ChosenFor::Param(crate::program::to_index(i)),
                    ty: var,
                    wanted: Wanted::Bound {
                        bound,
                        param: *name,
                    },
                });
            }
        }
        let mut params = Vec::new();
        for p in &sig.params {
            let ty = match p {
                ParamSig::Value(t) => *t,
                ParamSig::Const { ty, is_type, .. } => {
                    if *is_type {
                        self.prim(Prim::Type)
                    } else {
                        *ty
                    }
                }
                // A method called by path takes its receiver first.
                ParamSig::SelfShort(_) | ParamSig::SelfTyped(_) | ParamSig::Lifetime(_) => {
                    continue;
                }
            };
            params.push(self.generic_in(ty, def, &fresh, 0));
        }
        let ret = self.generic_in(sig.ret, def, &fresh, 0);
        (params, ret)
    }

    fn generic_in(&mut self, ty: TyId, def: DefId, fresh: &HashMap<u32, TyId>, depth: u32) -> TyId {
        if depth > crate::types::MAX_NESTING {
            return ty;
        }
        if let TyKind::Param { def: d, index } = self.kind(ty)
            && d == def
            && let Some(&var) = fresh.get(&index)
        {
            return var;
        }
        self.map(ty, &mut |c, t| Some(c.generic_in(t, def, fresh, depth + 1)))
    }

    /// The enum a variant belongs to, and the variant's constructor: the
    /// enum itself for a variant with no payload, or a routine from the
    /// payload to the enum.
    fn variant(&mut self, def: DefId, index: u32, expected: Option<TyId>) -> TyId {
        let Some(enum_ty) = self.enum_type(def, expected) else {
            return self.unknown();
        };
        match self
            .variants_of(enum_ty)
            .and_then(|v| v.get(index as usize).cloned())
        {
            Some((_, None)) => enum_ty,
            Some((_, Some(payload))) => self.intern(TyKind::Routine {
                kind: RoutineKind::Fn,
                params: vec![payload],
                ret: enum_ty,
            }),
            None => self.unknown(),
        }
    }

    /// The type of the enum `def` defines: itself, or a call of it with a
    /// fresh variable for each argument, unless `expected` already is one.
    fn enum_type(&mut self, def: DefId, expected: Option<TyId>) -> Option<TyId> {
        match self.b.program.file(def.file).hir.item(def.item).kind {
            ItemKind::Const { .. } => Some(self.intern(TyKind::Named(def))),
            ItemKind::Routine(routine) => {
                if let Some(e) = expected {
                    let e = self.shallow(e);
                    if matches!(self.kind(e), TyKind::Apply { def: d, .. } if d == def) {
                        return Some(e);
                    }
                }
                let count = self.b.program.file(def.file).hir.list(routine.params).len();
                let args = (0..count)
                    .map(|_| TyArg::Ty(self.fresh(VarKind::Any)))
                    .collect();
                Some(self.intern(TyKind::Apply { def, args }))
            }
            _ => None,
        }
    }

    /// The variants of an enum type, with its arguments put in.
    fn variants_of(&mut self, ty: TyId) -> Option<Vec<(Symbol, Option<TyId>)>> {
        let ty = self.shallow(ty);
        let body = match self.kind(ty) {
            TyKind::Enum(..) => ty,
            TyKind::Named(def) => self.named_body(def)?,
            TyKind::Apply { .. } => match self.expansion(ty)? {
                Expansion::Nominal { body, .. } => body,
                _ => return None,
            },
            _ => return None,
        };
        match self.kind(body) {
            TyKind::Enum(variants, _) => Some(variants),
            _ => None,
        }
    }

    /// The fields of a record, object or view type, with its arguments put
    /// in.
    fn fields_of(&mut self, ty: TyId) -> Option<Vec<FieldTy>> {
        let ty = self.shallow(ty);
        let body = match self.kind(ty) {
            TyKind::Shape { .. } => ty,
            TyKind::Named(def) => self.named_body(def)?,
            TyKind::Apply { .. } => match self.expansion(ty)? {
                Expansion::Nominal { body, .. } => body,
                _ => return None,
            },
            _ => return None,
        };
        match self.kind(body) {
            TyKind::Shape { fields, .. } => Some(fields),
            _ => None,
        }
    }

    /// The structure a `const` named type is written with.
    fn named_body(&mut self, def: DefId) -> Option<TyId> {
        let ItemKind::Const {
            value: Some(value), ..
        } = self.b.program.file(def.file).hir.item(def.item).kind
        else {
            return None;
        };
        match self.b.program.file(def.file).hir.expr(value).kind {
            ExprKind::Type(t) => Some(self.b.ty(def.file, t)),
            _ => None,
        }
    }

    /// `ty` behind any number of `&`, `gc`, `frozen gc` and `rc`, as field
    /// access and indexing look through them.
    fn deref_all(&mut self, ty: TyId) -> TyId {
        let mut ty = self.shallow(ty);
        for _ in 0..crate::types::MAX_NESTING {
            match self.kind(ty) {
                TyKind::Ref { inner, .. }
                | TyKind::Pointer {
                    kind: PointerKind::Gc | PointerKind::FrozenGc | PointerKind::Rc,
                    inner,
                } => ty = self.shallow(inner),
                _ => return ty,
            }
        }
        ty
    }

    /// The type of `base.name`. Reading an optional field (`name?: T`)
    /// gives an `Option(T)`; `writing` it takes a `T`.
    fn field(&mut self, expr: ExprId, base: TyId, name: Symbol, writing: bool) -> TyId {
        let base = self.deref_all(base);
        let span = self.span(expr);
        self.check_field_access(span, base, name);
        match self.kind(base) {
            TyKind::Var(_)
            | TyKind::Unknown
            | TyKind::Error
            | TyKind::Param { .. }
            | TyKind::ConstParam { .. }
            | TyKind::Deferred(..)
            | TyKind::Const(_) => {
                return self.unknown();
            }
            // Properties of objects and views are looked up at runtime.
            TyKind::Shape {
                kind: cyallo_hir::hir::ShapeKind::Object | cyallo_hir::hir::ShapeKind::Dynamic,
                ..
            } => {}
            _ => {}
        }
        match self.fields_of(base) {
            Some(fields) => match fields.iter().find(|f| f.name == name) {
                Some(f) if f.optional && !writing => self.option_of(f.ty),
                Some(f) => f.ty,
                None if self.is_dynamic(base) => self.unknown(),
                None => {
                    let name = self.b.program.name(name);
                    self.no_field(expr, base, &name)
                }
            },
            None => match self.kind(base) {
                TyKind::Apply { .. } => self.unknown(),
                _ => {
                    let name = self.b.program.name(name);
                    self.no_field(expr, base, &name)
                }
            },
        }
    }

    /// True for an `object` or `dynamic` type, whose other properties are
    /// looked up at runtime.
    fn is_dynamic(&mut self, ty: TyId) -> bool {
        let ty = self.shallow(ty);
        let body = match self.kind(ty) {
            TyKind::Named(def) => self.named_body(def),
            TyKind::Apply { .. } => match self.expansion(ty) {
                Some(Expansion::Nominal { body, .. }) => Some(body),
                _ => None,
            },
            _ => Some(ty),
        };
        matches!(
            body.map(|b| self.kind(b)),
            Some(TyKind::Shape {
                kind: cyallo_hir::hir::ShapeKind::Object | cyallo_hir::hir::ShapeKind::Dynamic,
                ..
            })
        )
    }

    fn no_field(&mut self, expr: ExprId, ty: TyId, name: &str) -> TyId {
        let ty = self.resolve(ty);
        self.b.errors.push(AirError::NoField {
            file: self.file,
            span: self.span(expr),
            ty: self.b.table.display(self.b.program, ty),
            name: name.to_owned(),
        });
        self.intern(TyKind::Error)
    }

    /// The type a typed literal names: `Point{ .. }`, or a generated range.
    fn literal_type(&mut self, expr: ExprId, path: PathRef) -> Option<TyId> {
        let def = match path {
            PathRef::Lang(item) => match self.cx.lang.get(item)? {
                LangTarget::Item(def) => def,
                _ => return None,
            },
            PathRef::Written(_) => match self.b.resolution.exprs.get(&(self.file, expr))? {
                Res::Def(def) => *def,
                Res::SelfType => return self.self_ty,
                _ => return None,
            },
        };
        match self.b.program.file(def.file).hir.item(def.item).kind {
            ItemKind::Const { .. } => match self.b.const_class(def) {
                ConstClass::Nominal(_) => Some(self.intern(TyKind::Named(def))),
                ConstClass::Alias(ty) => Some(ty),
                _ => None,
            },
            ItemKind::Routine(routine) => {
                let count = self.b.program.file(def.file).hir.list(routine.params).len();
                let args = (0..count)
                    .map(|_| TyArg::Ty(self.fresh(VarKind::Any)))
                    .collect();
                Some(self.intern(TyKind::Apply { def, args }))
            }
            _ => None,
        }
    }

    /// The fields of a literal, checked against the type's: `ty` is the
    /// typed literal's type, or none for `.{ .. }`, which takes the expected
    /// type, or is a structural record of its fields.
    fn literal_fields(
        &mut self,
        expr: ExprId,
        ty: Option<TyId>,
        fields: cyallo_hir::hir::List<cyallo_hir::hir::FieldInit>,
        rest: Option<cyallo_hir::hir::LiteralRest>,
        expected: Option<TyId>,
    ) -> TyId {
        let inits = self.b.program.file(self.file).hir.list(fields);
        let target = ty.or(expected);
        let declared = target.and_then(|t| self.fields_of(t));
        let Some(declared) = declared else {
            // No type to check against.
            let mut tys = Vec::new();
            for init in inits {
                let name = self.field_name(init.name);
                let value_ty = match init.value {
                    Some(v) => self.expr(v, None),
                    None => self.shorthand(init.name),
                };
                tys.push(FieldTy {
                    name,
                    ty: value_ty,
                    optional: false,
                });
            }
            if let Some(base) = rest.and_then(|r| r.base) {
                self.expr(base, target);
            }
            return match target {
                Some(t) => {
                    self.incomplete = true;
                    t
                }
                None => self.intern(TyKind::Shape {
                    kind: cyallo_hir::hir::ShapeKind::Record,
                    fields: tys,
                    open: false,
                    given_up: crate::types::GivenUp::NONE,
                }),
            };
        };
        let target = target.expect("fields came from a target");
        let cant_build = self.check_literal(expr, target);
        let mut given = HashSet::default();
        for init in inits {
            let name = self.field_name(init.name);
            given.insert(name);
            let want = declared.iter().find(|f| f.name == name).map(|f| f.ty);
            match (want, init.value) {
                (Some(want), Some(v)) => {
                    self.expect(v, want);
                }
                (Some(want), None) => {
                    let found = self.shorthand(init.name);
                    self.coerce(found, want, init.span);
                }
                (None, value) => {
                    if let Some(v) = value {
                        self.expr(v, None);
                    }
                    let resolved = self.resolve(target);
                    self.b.errors.push(AirError::NoField {
                        file: self.file,
                        span: init.span,
                        ty: self.b.table.display(self.b.program, resolved),
                        name: self.b.program.name(name),
                    });
                }
            }
        }
        match rest {
            Some(rest) => {
                if let Some(base) = rest.base {
                    self.expect(base, target);
                }
            }
            None => {
                let missing: Vec<String> = declared
                    .iter()
                    .filter(|f| !given.contains(&f.name) && !f.optional)
                    .map(|f| format!("`{}`", self.b.program.name(f.name)))
                    .collect();
                if !missing.is_empty() && !cant_build && !self.is_dynamic(target) {
                    self.b.errors.push(AirError::MissingFields {
                        file: self.file,
                        span: self.span(expr),
                        names: missing.join(", "),
                    });
                }
            }
        }
        target
    }

    fn field_name(&self, name: FieldName) -> Symbol {
        match name {
            FieldName::Ident(ident) => ident.name,
            FieldName::Lang(field) => self.b.program.intern(field.name()).unwrap_or(Symbol(0)),
        }
    }

    /// The value of a shorthand field `x`, the variable of that name.
    fn shorthand(&mut self, name: FieldName) -> TyId {
        let FieldName::Ident(ident) = name else {
            return self.unknown();
        };
        // The resolver records a shorthand by the literal and its position;
        // the variable's binding is found by name among the locals here.
        let hir = &self.b.program.file(self.file).hir;
        let found = self
            .locals
            .iter()
            .find(|(pat, _)| {
                matches!(hir.pat(**pat).kind, PatKind::Binding { name: BindingName::Ident(n), .. }
                    if n.name == ident.name)
            })
            .map(|(_, &ty)| ty);
        match found {
            Some(ty) => ty,
            None => self.unknown(),
        }
    }

    fn unary(
        &mut self,
        expr: ExprId,
        op: UnaryOp,
        operand: ExprId,
        expected: Option<TyId>,
    ) -> TyId {
        match op {
            UnaryOp::Neg => {
                // `-1` is one literal, so `-128i8` fits.
                let node = *self.b.program.file(self.file).hir.expr(operand);
                let ty = match node.kind {
                    ExprKind::Lit(kind @ (LitKind::Int | LitKind::Float)) => {
                        let ty = self.literal(operand, kind, true, expected);
                        self.exprs.push((operand, ty));
                        ty
                    }
                    _ => self.expr(operand, expected),
                };
                let t = self.shallow(ty);
                match self.kind(t) {
                    TyKind::Prim(p) if p.is_signed() || p.is_float() => ty,
                    TyKind::Var(_) => ty,
                    TyKind::Prim(p) => self.bad_operand(expr, "-", p),
                    _ => {
                        self.want_operator(expr, "Neg", t, None);
                        self.unary_trait(expr, "Neg", "-", t)
                    }
                }
            }
            UnaryOp::Not => {
                let ty = self.expr(operand, expected);
                let t = self.shallow(ty);
                match self.kind(t) {
                    TyKind::Prim(p) if p == Prim::Bool || p.is_int() => ty,
                    TyKind::Var(_) => ty,
                    TyKind::Prim(p) => self.bad_operand(expr, "!", p),
                    _ => {
                        self.want_operator(expr, "Not", t, None);
                        self.unary_trait(expr, "Not", "!", t)
                    }
                }
            }
            UnaryOp::Deref => {
                let ty = self.expr(operand, None);
                self.note_through(expr, ty, None);
                let t = self.shallow(ty);
                match self.kind(t) {
                    TyKind::Ref { inner, .. }
                    | TyKind::Pointer {
                        kind: PointerKind::Gc | PointerKind::FrozenGc | PointerKind::Rc,
                        inner,
                    } => inner,
                    _ => self.unknown(),
                }
            }
            UnaryOp::Ref | UnaryOp::RefMut => {
                let hint = match expected.map(|e| self.shallow(e)).map(|e| self.kind(e)) {
                    Some(TyKind::Ref { inner, .. }) => Some(inner),
                    _ => None,
                };
                let inner = self.expr(operand, hint);
                if op == UnaryOp::RefMut {
                    self.note_mut_ref(expr, operand, inner);
                    self.check_frozen_write(operand);
                }
                // `&T` of a type is a type (S38).
                let shown = self.shallow(inner);
                if self.b.table.kind(shown) == &TyKind::Prim(Prim::Type) {
                    return inner;
                }
                self.intern(TyKind::Ref {
                    region: Region::Elided,
                    mutable: op == UnaryOp::RefMut,
                    inner,
                })
            }
        }
    }

    fn bad_operand(&mut self, expr: ExprId, op: &str, ty: Prim) -> TyId {
        self.b.errors.push(AirError::BadOperand {
            file: self.file,
            span: self.span(expr),
            op: op.to_owned(),
            ty: ty.to_string(),
        });
        self.intern(TyKind::Error)
    }

    /// `a + b - c`, left to right.
    fn binary(
        &mut self,
        first: ExprId,
        rest: cyallo_hir::hir::List<cyallo_hir::hir::BinaryTerm>,
        expected: Option<TyId>,
    ) -> TyId {
        let terms = self.b.program.file(self.file).hir.list(rest);
        let operand_hint = match terms.first().map(|t| t.op) {
            Some(op) if is_arithmetic(op) => expected,
            _ => None,
        };
        let mut left = self.expr(first, operand_hint);
        let first_span = self.span(first);
        for term in terms {
            let span = Span {
                start: first_span.start,
                end: term.span.end,
            };
            left = match term.op {
                BinaryOp::And | BinaryOp::Or => {
                    let bool_ = self.prim(Prim::Bool);
                    self.coerce(left, bool_, first_span);
                    self.expect(term.operand, bool_);
                    bool_
                }
                BinaryOp::Eq
                | BinaryOp::Ne
                | BinaryOp::Lt
                | BinaryOp::Le
                | BinaryOp::Gt
                | BinaryOp::Ge => {
                    let right = self.expr(term.operand, Some(left));
                    if !self.unify(left, right) {
                        self.mismatch(term.operand, left, right);
                    }
                    let trait_name = if matches!(term.op, BinaryOp::Eq | BinaryOp::Ne) {
                        "PartialEq"
                    } else {
                        "PartialOrd"
                    };
                    self.comparable(span, term.op, left, trait_name);
                    let peeled = self.peel_refs(left);
                    self.want_operator(term.operand, trait_name, peeled, Some(peeled));
                    self.prim(Prim::Bool)
                }
                BinaryOp::Shl | BinaryOp::Shr => {
                    let right = self.expr(term.operand, None);
                    self.integer_operand(span, op_text(term.op), left);
                    self.integer_operand(self.span(term.operand), op_text(term.op), right);
                    left
                }
                op => {
                    let right = self.expr(term.operand, Some(left));
                    self.want_operator(term.operand, operator_trait_name(op), left, Some(right));
                    self.arithmetic(span, op, left, right)
                }
            };
        }
        left
    }

    fn mismatch(&mut self, at: ExprId, expected: TyId, found: TyId) {
        let expected = self.resolve(expected);
        let found = self.resolve(found);
        if self.has_error(expected) || self.has_error(found) {
            return;
        }
        self.b.errors.push(AirError::TypeMismatch {
            file: self.file,
            span: self.span(at),
            expected: self.b.table.display(self.b.program, expected),
            found: self.b.table.display(self.b.program, found),
        });
    }

    /// `left op right` for an arithmetic or bitwise operator: both sides
    /// one primitive type. Other types go through traits (stage 3b).
    fn arithmetic(&mut self, span: Span, op: BinaryOp, left: TyId, right: TyId) -> TyId {
        let l = self.shallow(left);
        let r = self.shallow(right);
        let primitive =
            |c: &mut Self, t: TyId| matches!(c.kind(t), TyKind::Prim(_) | TyKind::Var(_));
        if !primitive(self, l) || !primitive(self, r) {
            return self.user_operator(span, op, l, r);
        }
        if !self.unify(l, r) {
            let (lr, rr) = (self.resolve(l), self.resolve(r));
            self.b.errors.push(AirError::TypeMismatch {
                file: self.file,
                span,
                expected: self.b.table.display(self.b.program, lr),
                found: self.b.table.display(self.b.program, rr),
            });
            return self.intern(TyKind::Error);
        }
        let t = self.shallow(l);
        let ok = match self.kind(t) {
            TyKind::Prim(p) => match op {
                BinaryOp::BitAnd | BinaryOp::BitOr | BinaryOp::BitXor => {
                    p == Prim::Bool || p.is_int()
                }
                _ => p.is_int() || p.is_float(),
            },
            _ => true,
        };
        if !ok {
            let TyKind::Prim(p) = self.kind(t) else {
                unreachable!()
            };
            self.b.errors.push(AirError::BadOperand {
                file: self.file,
                span,
                op: op_text(op).to_owned(),
                ty: p.to_string(),
            });
            return self.intern(TyKind::Error);
        }
        l
    }

    fn integer_operand(&mut self, span: Span, op: &str, ty: TyId) {
        let t = self.shallow(ty);
        if let TyKind::Prim(p) = self.kind(t)
            && !p.is_int()
        {
            self.b.errors.push(AirError::BadOperand {
                file: self.file,
                span,
                op: op.to_owned(),
                ty: p.to_string(),
            });
        }
    }

    /// `value as T`: between numeric types, `bool` and `char` to integers,
    /// and `u8` to `char`.
    fn cast(&mut self, expr: ExprId, from: TyId, to: TyId) {
        let f = self.shallow(from);
        let t = self.shallow(to);
        // A literal takes the target type when it can.
        if let TyKind::Var(id) = self.kind(f) {
            if self.unify(f, t) {
                return;
            }
            // A number literal casts to another numeric type; a string
            // literal is text, which `as` doesn't convert.
            let kind = self.var(id).map(|i| self.vars[i].kind);
            let target_numeric =
                matches!(self.kind(t), TyKind::Prim(p) if p.is_int() || p.is_float());
            let ok = match kind {
                Some(VarKind::Int | VarKind::Float) => target_numeric,
                Some(VarKind::Str) => false,
                _ => {
                    self.incomplete = true;
                    true
                }
            };
            if !ok {
                let (fr, tr) = (self.resolve(f), self.resolve(t));
                self.b.errors.push(AirError::BadCast {
                    file: self.file,
                    span: self.span(expr),
                    from: self.b.table.display(self.b.program, fr),
                    to: self.b.table.display(self.b.program, tr),
                });
            }
            return;
        }
        let ok = match (self.kind(f), self.kind(t)) {
            (TyKind::Prim(a), TyKind::Prim(b)) => {
                (a.is_number() && b.is_number())
                    || (matches!(a.class(), PrimClass::Bool | PrimClass::Char) && b.is_int())
                    || (a == Prim::U8 && b == Prim::Char)
                    || a == b
            }
            _ => {
                // Other casts need types stage 3b knows.
                self.incomplete = true;
                true
            }
        };
        if !ok {
            let (fr, tr) = (self.resolve(f), self.resolve(t));
            self.b.errors.push(AirError::BadCast {
                file: self.file,
                span: self.span(expr),
                from: self.b.table.display(self.b.program, fr),
                to: self.b.table.display(self.b.program, tr),
            });
        }
    }

    /// `Option(T)`, through the lang item.
    fn option_of(&mut self, inner: TyId) -> TyId {
        match self.cx.lang.decls.get("Option") {
            Some(&def) => self.intern(TyKind::Apply {
                def,
                args: vec![TyArg::Ty(inner)],
            }),
            None => self.unknown(),
        }
    }

    fn call(
        &mut self,
        expr: ExprId,
        callee: ExprId,
        args: cyallo_hir::hir::List<ExprId>,
        expected: Option<TyId>,
    ) -> TyId {
        let args = self.list(args);
        // A call of a type-building `fn` is a type.
        if let Some(&Res::Def(def)) = self.b.resolution.exprs.get(&(self.file, callee))
            && self
                .b
                .table
                .routines
                .get(&def)
                .is_some_and(|s| s.builds_type)
        {
            let ret = self.b.table.routines[&def].ret;
            self.exprs
                .push((callee, self.b.table.intern(TyKind::Prim(Prim::Type))));
            return ret;
        }
        // A trait member: its `impl` comes from the arguments' types.
        if let Some((trait_def, member)) = self.trait_member_callee(callee) {
            let unknown = self.intern(TyKind::Unknown);
            self.exprs.push((callee, unknown));
            return self.trait_member_call(expr, trait_def, member, args, expected);
        }
        let callee_ty = self.expr(callee, expected);
        let t = self.shallow(callee_ty);
        match self.kind(t) {
            TyKind::Routine { kind, params, ret } => {
                if params.len() != args.len() {
                    self.b.errors.push(AirError::ArgumentCount {
                        file: self.file,
                        span: self.span(expr),
                        expected: crate::program::to_index(params.len()),
                        found: crate::program::to_index(args.len()),
                    });
                }
                if let Some(e) = expected {
                    // The expected result helps infer the arguments.
                    self.coerces(ret, e);
                }
                let mut typed = Vec::with_capacity(args.len());
                for (i, &arg) in args.iter().enumerate() {
                    match params.get(i) {
                        Some(&p) => {
                            let ty = self.expect(arg, p);
                            typed.push((arg, ty, p));
                        }
                        None => {
                            self.expr(arg, None);
                        }
                    }
                }
                self.note_const_args(callee, &typed);
                self.check_unsafe_call(expr, kind);
                if self.pure.is_some() {
                    let def = match self.b.resolution.exprs.get(&(self.file, callee)) {
                        Some(&Res::Def(d))
                            if matches!(
                                self.b.program.file(d.file).hir.item(d.item).kind,
                                ItemKind::Routine(_)
                            ) =>
                        {
                            Some(d)
                        }
                        _ => None,
                    };
                    self.note_call(expr, Some(callee), kind, def, &typed);
                }
                ret
            }
            TyKind::Var(_) | TyKind::Unknown | TyKind::Error => {
                for &arg in args {
                    self.expr(arg, None);
                }
                self.unknown()
            }
            _ => {
                for &arg in args {
                    self.expr(arg, None);
                }
                let resolved = self.resolve(t);
                self.b.errors.push(AirError::NotCallable {
                    file: self.file,
                    span: self.span(callee),
                    ty: self.b.table.display(self.b.program, resolved),
                });
                self.intern(TyKind::Error)
            }
        }
    }

    // ---- Traits ----

    /// `x.m(args)`: the method found for the receiver's type or what it
    /// points to (Q35.5, Q35.6).
    /// `ty`, shallow, with a text literal nothing has fixed yet taken as
    /// `&utf8` (Q23.8): calling a method on it or indexing it is not a use
    /// that says otherwise.
    fn fix_text(&mut self, ty: TyId) -> TyId {
        let ty = self.shallow(ty);
        if let TyKind::Var(id) = self.kind(ty)
            && self
                .var(id)
                .is_some_and(|i| self.vars[i].kind == VarKind::Str)
        {
            let text = self.text_ref(Prim::Utf8);
            self.unify(ty, text);
            return self.shallow(ty);
        }
        ty
    }

    /// Notes the arguments of the `const` parameters, other than types, of
    /// the routine `callee` names, to be evaluated.
    fn note_const_args(&mut self, callee: ExprId, typed: &[(ExprId, TyId, TyId)]) {
        let Some(&Res::Def(def)) = self.b.resolution.exprs.get(&(self.file, callee)) else {
            return;
        };
        let Some(sig) = self.b.table.routines.get(&def) else {
            return;
        };
        // The parameters an argument is written for.
        let params = sig.params.iter().filter(|p| {
            !matches!(
                p,
                ParamSig::SelfShort(_) | ParamSig::SelfTyped(_) | ParamSig::Lifetime(_)
            )
        });
        for (param, &(arg, ..)) in params.zip(typed) {
            if let &ParamSig::Const {
                ty, is_type: false, ..
            } = param
            {
                self.b.const_args.push((self.file, arg, self.def, ty));
            }
        }
    }

    fn method_call(
        &mut self,
        expr: ExprId,
        receiver: ExprId,
        recv: TyId,
        name: Symbol,
        args: &[ExprId],
        expected: Option<TyId>,
    ) -> TyId {
        let mut step = self.fix_text(recv);
        let mut found = None;
        let mut derefs = 0;
        self.scope = self.member_scope(expr);
        for _ in 0..crate::types::MAX_NESTING {
            if let Some(f) = self.lookup(step, name) {
                found = Some(f);
                break;
            }
            derefs += 1;
            match self.deref_step(step) {
                Some(next) => step = self.shallow(next),
                None => break,
            }
        }
        self.scope = None;
        self.report_ambiguous(expr, name);
        let Some(found) = found else {
            for &arg in args {
                self.expr(arg, None);
            }
            return self.no_method(expr, step, name);
        };
        self.check_dyn_method(expr, step, found.def);
        self.b.table.resolved.insert(
            (self.file, expr),
            super::Resolved {
                def: found.def,
                derefs,
            },
        );
        let Some((self_param, params, ret)) = self.found_signature(&found, Some(expr)) else {
            return self.unknown();
        };
        let ret = self.check_args(expr, &params, args, ret, expected);
        let kind = self
            .b
            .table
            .routines
            .get(&found.def)
            .map_or(RoutineKind::Fn, |s| s.kind);
        self.check_unsafe_call(expr, kind);
        if self.pure.is_some() {
            // Reaching the receiver goes through what `step` was reached by.
            self.note_through(expr, recv, Some(step));
            let kind = self
                .b
                .table
                .routines
                .get(&found.def)
                .map_or(RoutineKind::Fn, |s| s.kind);
            let mut typed = Vec::with_capacity(args.len() + 1);
            if let Some(p) = self_param {
                typed.push((receiver, recv, p));
            }
            let found_args = std::mem::take(&mut self.arg_types);
            for ((&arg, &ty), &p) in args.iter().zip(&found_args).zip(&params) {
                typed.push((arg, ty, p));
            }
            self.note_call(expr, None, kind, Some(found.def), &typed);
        }
        ret
    }

    /// Reports a call of an `unsafe proc` outside an `unsafe { .. }` block
    /// (S25, Q17.7), as Rust 2024 does in an unsafe routine's body too.
    fn check_unsafe_call(&mut self, expr: ExprId, kind: RoutineKind) {
        if kind == RoutineKind::UnsafeProc && self.unsafe_depth == 0 {
            self.b.errors.push(AirError::UnsafeCall {
                file: self.file,
                span: self.span(expr),
            });
        }
    }

    /// Reports each bound of a generic routine used here that the type
    /// inferred for it doesn't meet. A type not inferred meets any.
    fn check_bounds(&mut self) {
        for check in std::mem::take(&mut self.bound_checks) {
            let (bound, param) = match check.wanted {
                Wanted::Bound { bound, param } => (bound, param),
                Wanted::Known { index, inst } => {
                    let def = self.b.impls.all[index].def;
                    let nested = self.chosen_for(def, &inst, 0);
                    self.record_chosen(check.expr, check.of, def, nested);
                    continue;
                }
                Wanted::Dyn { target, object } => {
                    self.check_dyn(check.expr, check.ty, target, object);
                    continue;
                }
                Wanted::Impl { trait_def, asked } => {
                    let ty = self.shallow(check.ty);
                    if let Some((index, inst)) = self.impl_for(ty, trait_def, &asked) {
                        let def = self.b.impls.all[index].def;
                        let nested = self.chosen_for(def, &inst, 0);
                        self.record_chosen(check.expr, check.of, def, nested);
                    }
                    continue;
                }
            };
            let ty = self.shallow(check.ty);
            if matches!(
                self.kind(ty),
                TyKind::Var(_) | TyKind::Unknown | TyKind::Error
            ) {
                continue;
            }
            let bound = bound.map(|b| self.resolve(b));
            let lifted = bound.is_some_and(|b| self.lifts_sized(b));
            if !lifted && !self.has_marker(ty, marker::Marker::Sized) {
                let shown = self.resolve(ty);
                if !self.has_error(shown) {
                    self.b.errors.push(AirError::NotSized {
                        file: self.file,
                        span: self.span(check.expr),
                        ty: self.b.table.display(self.b.program, shown),
                        param: self.b.program.name(param),
                    });
                }
            }
            let Some(bound) = bound else { continue };
            for trait_ty in self.bound_traits(bound) {
                if let Some(found) = self.implementing(ty, trait_ty, 0) {
                    if let Some((impl_def, nested)) = found {
                        self.record_chosen(check.expr, check.of, impl_def, nested);
                    }
                    // Code generic over the bound may use its supertraits
                    // too: their `impl`s are chosen here as well.
                    for s in self.supertraits(trait_ty) {
                        if let Some(Some((impl_def, nested))) = self.implementing(ty, s, 0) {
                            self.record_chosen(check.expr, check.of, impl_def, nested);
                        }
                    }
                    continue;
                }
                let shown = self.resolve(ty);
                if self.has_error(shown) {
                    continue;
                }
                self.b.errors.push(AirError::BoundNotMet {
                    file: self.file,
                    span: self.span(check.expr),
                    ty: self.b.table.display(self.b.program, shown),
                    bound: self.b.table.display(self.b.program, trait_ty),
                    param: self.b.program.name(param),
                });
            }
        }
    }

    /// Asks, once inference is done, for the `impl` of the operator trait
    /// `trait_name` chosen for `ty` at `at`, to record it; `rhs` is the
    /// trait's parameter, for one built by a `fn` (`Add(Rhs)`). A
    /// primitive type has none to record.
    fn want_operator(&mut self, at: ExprId, trait_name: &str, ty: TyId, rhs: Option<TyId>) {
        let ty = self.shallow(ty);
        if matches!(self.kind(ty), TyKind::Prim(_)) {
            return;
        }
        let Some(trait_def) = self.operator_trait(trait_name) else {
            return;
        };
        let mut asked = traits::Inst::default();
        let built = matches!(
            self.b
                .program
                .file(trait_def.file)
                .hir
                .item(trait_def.item)
                .kind,
            ItemKind::Routine(_)
        );
        if built && let Some(rhs) = rhs {
            asked.const_params.insert((trait_def, 0), rhs);
        }
        self.bound_checks.push(BoundCheck {
            expr: at,
            of: super::ChosenFor::SelfType,
            ty,
            wanted: Wanted::Impl { trait_def, asked },
        });
    }

    /// `ty` with the references around it taken off.
    fn peel_refs(&mut self, ty: TyId) -> TyId {
        let mut t = self.shallow(ty);
        for _ in 0..crate::types::MAX_NESTING {
            match self.kind(t) {
                TyKind::Ref { inner, .. } => t = self.shallow(inner),
                _ => break,
            }
        }
        t
    }

    /// Records that the `impl` `def` was chosen at `expr` for `of`.
    fn record_chosen(
        &mut self,
        expr: ExprId,
        of: super::ChosenFor,
        impl_def: DefId,
        nested: Vec<super::Chosen>,
    ) {
        self.b
            .table
            .chosen
            .entry((self.file, expr))
            .or_default()
            .push(super::Chosen {
                of,
                impl_def,
                nested,
            });
    }

    /// The traits in scope for the member `expr` names, as resolution saw
    /// them.
    fn member_scope(&self, expr: ExprId) -> Option<Vec<DefId>> {
        self.b
            .resolution
            .member_traits
            .get(&(self.file, expr))
            .cloned()
    }

    /// Reports that the last lookup found the method in several traits.
    fn report_ambiguous(&mut self, expr: ExprId, name: Symbol) {
        let traits = std::mem::take(&mut self.ambiguous);
        if traits.len() < 2 {
            return;
        }
        let names: Vec<String> = traits
            .iter()
            .map(|t| {
                let n = crate::resolve::item_name(&self.b.program.file(t.file).hir, t.item)
                    .map(|(n, _)| self.b.program.name(n))
                    .unwrap_or_default();
                format!("`{n}`")
            })
            .collect();
        self.b.errors.push(AirError::AmbiguousMethod {
            file: self.file,
            span: self.span(expr),
            name: self.b.program.name(name),
            traits: names.join(" and "),
        });
    }

    /// What `ty` points to, for a method call that looks through it:
    /// `&`, `gc`, `frozen gc` and `rc`, then a `Deref` `impl`'s `Target`;
    /// an array, as a slice.
    fn deref_step(&mut self, ty: TyId) -> Option<TyId> {
        match self.kind(ty) {
            TyKind::Ref { inner, .. }
            | TyKind::Pointer {
                kind: PointerKind::Gc | PointerKind::FrozenGc | PointerKind::Rc,
                inner,
            } => Some(inner),
            // Last, an array as a slice, so `[N]T` gets `[]T`'s methods.
            TyKind::Array { elem, .. } => Some(self.intern(TyKind::Slice(elem))),
            TyKind::Var(_) | TyKind::Unknown | TyKind::Error | TyKind::Prim(_) => None,
            _ => {
                let deref = self.operator_trait("Deref")?;
                let target = self.b.program.intern("Target")?;
                self.project(ty, target, Some(deref))
            }
        }
    }

    /// Reports that `ty` has no method `name`, unless its type isn't known.
    fn no_method(&mut self, expr: ExprId, ty: TyId, name: Symbol) -> TyId {
        let ty = self.shallow(ty);
        match self.kind(ty) {
            TyKind::Var(_)
            | TyKind::Unknown
            | TyKind::Error
            | TyKind::Deferred(..)
            | TyKind::Const(_)
            | TyKind::Inline(..) => return self.unknown(),
            _ => {}
        }
        // On an object or view, `o.f()` calls the property `f` (Q35.8).
        if self.is_dynamic(ty) {
            return self.unknown();
        }
        let resolved = self.resolve(ty);
        self.b.errors.push(AirError::NoMethod {
            file: self.file,
            span: self.span(expr),
            ty: self.b.table.display(self.b.program, resolved),
            name: self.b.program.name(name),
        });
        self.intern(TyKind::Error)
    }

    /// Checks call arguments against `params`, and gives `ret`.
    fn check_args(
        &mut self,
        expr: ExprId,
        params: &[TyId],
        args: &[ExprId],
        ret: TyId,
        expected: Option<TyId>,
    ) -> TyId {
        if params.len() != args.len() {
            self.b.errors.push(AirError::ArgumentCount {
                file: self.file,
                span: self.span(expr),
                expected: crate::program::to_index(params.len()),
                found: crate::program::to_index(args.len()),
            });
        }
        if let Some(e) = expected {
            self.coerces(ret, e);
        }
        let mut found = Vec::with_capacity(args.len());
        for (i, &arg) in args.iter().enumerate() {
            found.push(match params.get(i) {
                Some(&p) => self.expect(arg, p),
                None => self.expr(arg, None),
            });
        }
        self.arg_types = found;
        ret
    }

    /// `Point::new` or `Self::None`: an associated routine as a value, with
    /// its receiver as the first parameter, or a variant.
    fn associated(&mut self, expr: ExprId, expected: Option<TyId>) -> TyId {
        let Some((base, name)) = self.path_base(expr) else {
            return self.unknown();
        };
        self.scope = self.member_scope(expr);
        let found = self.lookup(base, name);
        self.scope = None;
        self.report_ambiguous(expr, name);
        if let Some(found) = found {
            self.b.table.resolved.insert(
                (self.file, expr),
                super::Resolved {
                    def: found.def,
                    derefs: 0,
                },
            );
            let Some((receiver, params, ret)) = self.found_signature(&found, Some(expr)) else {
                return self.unknown();
            };
            let kind = self
                .b
                .table
                .routines
                .get(&found.def)
                .map_or(RoutineKind::Fn, |s| s.kind);
            let params = receiver.into_iter().chain(params).collect();
            return self.intern(TyKind::Routine { kind, params, ret });
        }
        // A variant through the type: `Self::Some`.
        if let Some(variants) = self.variants_of(base)
            && let Some((_, payload)) = variants.iter().find(|(n, _)| *n == name).cloned()
        {
            let base = self.shallow(base);
            return match payload {
                None => base,
                Some(p) => self.intern(TyKind::Routine {
                    kind: RoutineKind::Fn,
                    params: vec![p],
                    ret: base,
                }),
            };
        }
        let _ = expected;
        self.no_method(expr, base, name)
    }

    /// `left op right` on types that aren't primitive: through the
    /// operator's trait.
    /// `target op= found`: built in on primitives, otherwise through the
    /// operator's own assignment trait, `AddAssign` for `+=`, as MIR
    /// calls it. Kept out of [`Self::expr`], which recurses.
    #[inline(never)]
    fn compound_assign(
        &mut self,
        expr: ExprId,
        op: cyallo_hir::hir::AssignOp,
        target: TyId,
        found: TyId,
    ) {
        let span = self.span(expr);
        self.want_operator(expr, compound_trait_name(op), target, Some(found));
        let (l, r) = (self.shallow(target), self.shallow(found));
        let primitive = |c: &Self, t: TyId| matches!(c.kind(t), TyKind::Prim(_) | TyKind::Var(_));
        if primitive(self, l) && primitive(self, r) {
            self.arithmetic(span, assign_op(op), target, found);
        } else {
            let text = assign_op_text(op);
            self.trait_operator(span, (compound_trait_name(op), text), l, r);
        }
    }

    fn user_operator(&mut self, span: Span, op: BinaryOp, left: TyId, right: TyId) -> TyId {
        self.trait_operator(span, (operator_trait_name(op), op_text(op)), left, right)
    }

    /// `left op right` through the operator trait `trait_name`, whose
    /// operator is written `text`.
    fn trait_operator(
        &mut self,
        span: Span,
        (trait_name, text): (&str, &str),
        left: TyId,
        right: TyId,
    ) -> TyId {
        match self.operator_output(trait_name, left, Some(right)) {
            Some(out) => {
                self.note_operator(span, text, left);
                out
            }
            None => {
                let l = self.shallow(left);
                if matches!(
                    self.kind(l),
                    TyKind::Var(_) | TyKind::Unknown | TyKind::Error | TyKind::Deferred(..)
                ) {
                    return self.unknown();
                }
                let resolved = self.resolve(l);
                let ty = self.b.table.display(self.b.program, resolved);
                self.b.errors.push(AirError::BadOperand {
                    file: self.file,
                    span,
                    op: text.to_owned(),
                    ty,
                });
                self.intern(TyKind::Error)
            }
        }
    }

    /// `-x` or `!x` on a type that isn't primitive.
    fn unary_trait(&mut self, expr: ExprId, trait_name: &str, op: &str, ty: TyId) -> TyId {
        if matches!(
            self.kind(ty),
            TyKind::Unknown | TyKind::Error | TyKind::Deferred(..)
        ) {
            return self.unknown();
        }
        match self.operator_output(trait_name, ty, None) {
            Some(out) => {
                let span = self.span(expr);
                self.note_operator(span, op, ty);
                out
            }
            None => {
                let resolved = self.resolve(ty);
                let text = self.b.table.display(self.b.program, resolved);
                self.bad_operand_text(expr, op, &text)
            }
        }
    }

    /// A comparison on a type that isn't primitive needs `PartialEq` or
    /// `PartialOrd`.
    /// References compare by what they point to, as Rust's
    /// `impl PartialEq for &A` does.
    fn comparable(&mut self, span: Span, op: BinaryOp, ty: TyId, trait_name: &str) {
        let mut t = self.shallow(ty);
        for _ in 0..crate::types::MAX_NESTING {
            match self.kind(t) {
                TyKind::Ref { inner, .. } => t = self.shallow(inner),
                _ => break,
            }
        }
        if matches!(
            self.kind(t),
            TyKind::Prim(_)
                | TyKind::Var(_)
                | TyKind::Unknown
                | TyKind::Error
                | TyKind::Deferred(..)
                | TyKind::Const(_)
        ) {
            return;
        }
        let Some(trait_def) = self.operator_trait(trait_name) else {
            return;
        };
        let trait_ty = self.intern(TyKind::Named(trait_def));
        if self.implements(t, trait_ty, 0) {
            if self.pure.is_some() {
                self.proc_operator = self.operator_is_proc(t, trait_def);
                self.note_operator(span, op_text(op), t);
            }
        } else {
            let resolved = self.resolve(t);
            let text = self.b.table.display(self.b.program, resolved);
            self.b.errors.push(AirError::BadOperand {
                file: self.file,
                span,
                op: op_text(op).to_owned(),
                ty: text,
            });
        }
    }

    fn bad_operand_text(&mut self, expr: ExprId, op: &str, ty: &str) -> TyId {
        self.b.errors.push(AirError::BadOperand {
            file: self.file,
            span: self.span(expr),
            op: op.to_owned(),
            ty: ty.to_string(),
        });
        self.intern(TyKind::Error)
    }

    // ---- Closures ----

    /// `fn |x| e` or `proc [..] |x| e`: a routine value. Its parameter
    /// types come from what is written or from the routine type expected.
    fn closure(&mut self, closure: cyallo_hir::hir::Closure, expected: Option<TyId>) -> TyId {
        let params = self.b.program.file(self.file).hir.list(closure.params);
        let hint = expected.map(|e| self.shallow(e)).map(|e| self.kind(e));
        let (hint_params, hint_ret) = match hint {
            Some(TyKind::Routine {
                params: hp, ret, ..
            }) if hp.len() == params.len() => (hp, Some(ret)),
            _ => (Vec::new(), None),
        };
        let mut tys = Vec::new();
        for (i, p) in params.iter().enumerate() {
            let ty = match p.ty {
                Some(t) => self.b.ty(self.file, t),
                None => match hint_params.get(i) {
                    Some(&t) => t,
                    None => self.fresh(VarKind::Any),
                },
            };
            self.pattern(p.pat, ty);
            tys.push(ty);
        }
        let ret = match closure.ret {
            Some(t) => self.b.ty(self.file, t),
            None => hint_ret.unwrap_or_else(|| self.fresh(VarKind::Any)),
        };
        // `return` inside returns from the closure.
        let outer = std::mem::replace(&mut self.ret, ret);
        // A `fn` closure's body is pure, a `proc` closure's isn't; its
        // parameters are given to it.
        let outer_pure = self.pure;
        self.pure = match closure.kind {
            cyallo_hir::hir::ClosureKind::Fn => Some("fn"),
            _ => None,
        };
        for p in params {
            self.closure_pats.insert(p.pat);
        }
        let found = self.expr(closure.body, Some(ret));
        self.pure = outer_pure;
        let span = self.span(closure.body);
        self.coercing = Some(closure.body);
        self.coerce(found, ret, span);
        self.ret = outer;
        let kind = match closure.kind {
            cyallo_hir::hir::ClosureKind::Fn => RoutineKind::Fn,
            cyallo_hir::hir::ClosureKind::Proc => RoutineKind::Proc,
            cyallo_hir::hir::ClosureKind::UnsafeProc => RoutineKind::UnsafeProc,
        };
        self.intern(TyKind::Routine {
            kind,
            params: tys,
            ret,
        })
    }

    // ---- Patterns ----

    /// Checks that `pat` matches values of type `ty`, typing its bindings.
    fn pattern(&mut self, pat: PatId, ty: TyId) {
        let node = *self.b.program.file(self.file).hir.pat(pat);
        match node.kind {
            PatKind::Error | PatKind::Wild | PatKind::Rest => {}
            PatKind::Binding { mode, name, sub } => {
                // A capitalised name may be a `const`, which resolution
                // recorded as a path pattern.
                if let Some(&res) = self.b.resolution.pats.get(&(self.file, pat)) {
                    self.value_pattern(node.span, res, ty);
                    return;
                }
                let bound = match mode {
                    cyallo_hir::hir::BindingMode::Ref => self.intern(TyKind::Ref {
                        region: Region::Elided,
                        mutable: false,
                        inner: ty,
                    }),
                    cyallo_hir::hir::BindingMode::RefMut => self.intern(TyKind::Ref {
                        region: Region::Elided,
                        mutable: true,
                        inner: ty,
                    }),
                    _ => ty,
                };
                self.locals.insert(pat, bound);
                if let BindingName::Generated(local) = name {
                    self.generated.insert(local.number(), bound);
                }
                if let Some(sub) = sub {
                    self.pattern(sub, ty);
                }
            }
            PatKind::Lit { negative, kind } => {
                let span = node.span;
                let lit_ty = match kind {
                    LitKind::Int => self.fresh(VarKind::Int),
                    LitKind::Float => self.fresh(VarKind::Float),
                    LitKind::Bool(_) => self.prim(Prim::Bool),
                    LitKind::Char => self.prim(Prim::Char),
                    LitKind::Byte => self.prim(Prim::U8),
                    LitKind::Str => self.fresh(VarKind::Str),
                    LitKind::ByteStr => return,
                };
                if kind == LitKind::Int {
                    self.literals.push((span, lit_ty, negative));
                }
                self.coerce(lit_ty, ty, span);
            }
            PatKind::Range { start, end, .. } => {
                for p in [start, end].into_iter().flatten() {
                    self.pattern(p, ty);
                }
            }
            PatKind::Paren(inner) => self.pattern(inner, ty),
            PatKind::Or(alts) => {
                for alt in self
                    .b
                    .program
                    .file(self.file)
                    .hir
                    .list(alts)
                    .iter()
                    .copied()
                {
                    self.pattern(alt, ty);
                }
            }
            PatKind::Tuple(items) => {
                let items = self.b.program.file(self.file).hir.list(items);
                let t = self.deref_pattern(ty);
                match self.kind(t) {
                    TyKind::Tuple(tys) if !has_rest(self, items) && tys.len() != items.len() => {
                        self.pattern_mismatch(node.span, t, &format!("a tuple of {}", items.len()));
                    }
                    TyKind::Tuple(tys) => {
                        let rest_at = items.iter().position(|&p| is_rest(self, p));
                        for (i, &p) in items.iter().enumerate() {
                            let ty = match rest_at {
                                Some(r) if i > r => tys.get(tys.len() - (items.len() - i)).copied(),
                                _ => tys.get(i).copied(),
                            };
                            match ty {
                                Some(ty) => self.pattern(p, ty),
                                None => {
                                    let u = self.unknown();
                                    self.pattern(p, u);
                                }
                            }
                        }
                    }
                    TyKind::Var(_) if !has_rest(self, items) => {
                        let tys: Vec<TyId> =
                            items.iter().map(|_| self.fresh(VarKind::Any)).collect();
                        let tuple = self.intern(TyKind::Tuple(tys.clone()));
                        self.unify(t, tuple);
                        for (&p, ty) in items.iter().zip(tys) {
                            self.pattern(p, ty);
                        }
                    }
                    _ => {
                        for &p in items {
                            let u = self.unknown();
                            self.pattern(p, u);
                        }
                    }
                }
            }
            PatKind::TupleStruct { path, elems } => {
                let elems = self.b.program.file(self.file).hir.list(elems);
                let payload = self.variant_payload(pat, path, ty, node.span);
                match (payload, elems) {
                    (Some(Some(payload)), [one]) => self.pattern(*one, payload),
                    (Some(Some(payload)), many) => {
                        // A tuple payload, written as several elements.
                        let t = self.shallow(payload);
                        let tys = match self.kind(t) {
                            TyKind::Tuple(tys) if tys.len() == many.len() => tys,
                            _ => Vec::new(),
                        };
                        for (i, &p) in many.iter().enumerate() {
                            let ty = match tys.get(i) {
                                Some(&t) => t,
                                None => self.unknown(),
                            };
                            self.pattern(p, ty);
                        }
                    }
                    (_, elems) => {
                        for &p in elems {
                            let u = self.unknown();
                            self.pattern(p, u);
                        }
                    }
                }
            }
            PatKind::Path(path) => match self.b.resolution.pats.get(&(self.file, pat)) {
                // A `const` named by a longer path, as `limits::MAX`.
                Some(&res @ Res::Def(_)) => self.value_pattern(node.span, res, ty),
                _ => {
                    self.variant_payload(pat, path, ty, node.span);
                }
            },
            PatKind::Struct { fields, rest, .. } | PatKind::AnonStruct { fields, rest } => {
                let fields = self.b.program.file(self.file).hir.list(fields);
                let t = self.deref_pattern(ty);
                let named: Vec<(Symbol, Span)> =
                    fields.iter().map(|f| (f.name.name, f.name.span)).collect();
                self.check_struct_pattern(pat, t, &named, rest);
                let declared = self.fields_of(t);
                for f in fields {
                    let fty = match declared
                        .as_ref()
                        .and_then(|d| d.iter().find(|d| d.name == f.name.name))
                    {
                        Some(d) => d.ty,
                        None => self.unknown(),
                    };
                    self.pattern(f.pat, fty);
                }
            }
        }
    }

    /// A pattern looks through references to what they point to, as
    /// Rust's default binding modes do.
    pub(super) fn deref_pattern(&mut self, ty: TyId) -> TyId {
        let mut t = self.shallow(ty);
        while let TyKind::Ref { inner, .. } = self.kind(t) {
            t = self.shallow(inner);
        }
        t
    }

    /// For a pattern naming a variant: checks that its enum is `ty`, and
    /// gives the variant's payload type (the outer `Option`), if any (the
    /// inner).
    fn variant_payload(
        &mut self,
        pat: PatId,
        path: PathRef,
        ty: TyId,
        span: Span,
    ) -> Option<Option<TyId>> {
        let (def, index) = match path {
            PathRef::Lang(item) => match self.cx.lang.get(item)? {
                LangTarget::Variant { def, index } => (def, index),
                _ => return None,
            },
            PathRef::Written(_) => match self.b.resolution.pats.get(&(self.file, pat))? {
                Res::Variant { def, index } => (*def, *index),
                _ => {
                    self.incomplete = true;
                    return None;
                }
            },
        };
        let target = self.deref_pattern(ty);
        let enum_ty = self.enum_type(def, Some(target))?;
        self.coerce(enum_ty, target, span);
        let variants = self.variants_of(enum_ty)?;
        variants.get(index as usize).map(|(_, p)| *p)
    }

    fn pattern_mismatch(&mut self, span: Span, ty: TyId, what: &str) {
        let resolved = self.resolve(ty);
        self.b.errors.push(AirError::TypeMismatch {
            file: self.file,
            span,
            expected: self.b.table.display(self.b.program, resolved),
            found: what.to_owned(),
        });
    }
}

fn is_rest(c: &Checker<'_, '_, '_>, pat: PatId) -> bool {
    matches!(c.b.program.file(c.file).hir.pat(pat).kind, PatKind::Rest)
}

fn has_rest(c: &Checker<'_, '_, '_>, pats: &[PatId]) -> bool {
    pats.iter().any(|&p| is_rest(c, p))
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

/// The trait a binary operator goes through (Q35.1).
fn operator_trait_name(op: BinaryOp) -> &'static str {
    match op {
        BinaryOp::Add => "Add",
        BinaryOp::Sub => "Sub",
        BinaryOp::Mul => "Mul",
        BinaryOp::Div => "Div",
        BinaryOp::Rem => "Rem",
        BinaryOp::BitAnd => "BitAnd",
        BinaryOp::BitOr => "BitOr",
        BinaryOp::BitXor => "BitXor",
        BinaryOp::Shl => "Shl",
        BinaryOp::Shr => "Shr",
        BinaryOp::Eq | BinaryOp::Ne => "PartialEq",
        _ => "PartialOrd",
    }
}

/// The trait of a compound assignment, as MIR calls it.
fn compound_trait_name(op: cyallo_hir::hir::AssignOp) -> &'static str {
    use cyallo_hir::hir::AssignOp as A;
    match op {
        A::Sub => "SubAssign",
        A::Mul => "MulAssign",
        A::Div => "DivAssign",
        A::Rem => "RemAssign",
        A::BitXor => "BitXorAssign",
        A::BitAnd => "BitAndAssign",
        A::BitOr => "BitOrAssign",
        A::Shl => "ShlAssign",
        A::Shr => "ShrAssign",
        _ => "AddAssign",
    }
}

/// The binary operator a compound assignment applies.
fn assign_op(op: cyallo_hir::hir::AssignOp) -> BinaryOp {
    use cyallo_hir::hir::AssignOp as A;
    match op {
        A::Assign | A::Add => BinaryOp::Add,
        A::Sub => BinaryOp::Sub,
        A::Mul => BinaryOp::Mul,
        A::Div => BinaryOp::Div,
        A::Rem => BinaryOp::Rem,
        A::BitAnd => BinaryOp::BitAnd,
        A::BitOr => BinaryOp::BitOr,
        A::BitXor => BinaryOp::BitXor,
        A::Shl => BinaryOp::Shl,
        A::Shr => BinaryOp::Shr,
    }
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
    // Most literals have no suffix, and every suffix has an `i`, `u` or
    // `f` in it.
    if !text.bytes().any(|b| matches!(b, b'i' | b'u' | b'f')) {
        return None;
    }
    let digits = text
        .trim_start_matches("0x")
        .trim_start_matches("0o")
        .trim_start_matches("0b");
    let hex = text.starts_with("0x");
    Prim::ALL.iter().copied().find(|p| {
        p.is_number()
            && digits.ends_with(p.name())
            // In hex, `f32` could be digits; Rust allows no float suffix
            // there, and neither does Cyallo.
            && !(hex && p.is_float())
    })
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
    // A pattern's span may take in its `-`, which `negative` already says.
    let mut body = text.trim_start_matches('-').trim_start().replace('_', "");
    if let Some(s) = suffix(&body) {
        body.truncate(body.len() - s.name().len());
    }
    let (radix, digits) = if let Some(d) = body.strip_prefix("0x") {
        (16, d)
    } else if let Some(d) = body.strip_prefix("0o") {
        (8, d)
    } else if let Some(d) = body.strip_prefix("0b") {
        (2, d)
    } else {
        (10, body.as_str())
    };
    let Ok(value) = u128::from_str_radix(digits, radix) else {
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
        !negative && (bits == 128 || value < (1u128 << bits))
    }
}
