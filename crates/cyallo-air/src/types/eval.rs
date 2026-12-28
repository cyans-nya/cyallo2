//! Stage 2: expanding the types that calls build (Q26.1).
//!
//! `List(i32)` is a call of a type-building `fn`. Expanding it runs the
//! `fn`'s body with its parameters bound to the arguments, which may be
//! symbols such as a generic `T`. What a body can give:
//!
//! - **a named type**, the record, object, view or enum it ends with, with
//!   the arguments put in: `Option(i32)` is `enum { Some: i32, None }`.
//!   The type's identity is the call, its `fn` and arguments; the expanded
//!   structure only describes it, so `A(i32)` and `B(i32)` differ even when
//!   their bodies look alike;
//! - **another type**, which the call is an alias of: `Id(i32)` is `i32`
//!   when `Id`'s body is `{ T }`, and `Wrap(i32)` is `A(i32)` when its body
//!   is `{ A(T) }`. Only a body that creates a type makes a new one;
//! - **nothing yet**, for a `#[cyallo::runtime]` type such as `Vec(T)`, which the
//!   runtime provides;
//! - **a stop**, where the body branches on a generic parameter, or runs
//!   code the value evaluator can't: the call stays as written. Two such
//!   calls are equal only if they call the same `fn` with equal arguments.
//!
//! Expansion is lazy inside a type: a field of type `Tree(T)` stays a call,
//! so a recursive type doesn't loop. A call whose arguments keep growing,
//! as `Grow(List(T))` in `Grow`'s own body, is stopped by a nesting limit,
//! with fuel as a backstop.
//!
//! A body that runs statements or branches, such as an `if` on a known
//! argument, is checked and run as bytecode ([`super::comptime`], Q44.8).

use cyallo_hir::TypeId;
use cyallo_hir::hir::{ExprKind, ItemKind, ParamKind, ShapeKind, TypeKind};
use cyallo_lexer::{Span, Symbol};
use rustc_hash::FxHashMap as HashMap;
use std::sync::Arc;

use super::{
    Applied, Builder, FieldTy, GivenUp, NominalKind, Region, TyArg, TyId, TyKind, Written,
};
use crate::error::AirError;
use crate::program::FileId;
use crate::res::{DefId, Local, Res};

/// Expansions allowed for one program before stopping, as a backstop to
/// the nesting limit (Q17.5's default).
pub const FUEL: u32 = 100_000;

/// How deeply calls may nest in a type's arguments, as `List(List(..))`.
pub const MAX_NESTING: u32 = 64;

/// What a call of a type-building `fn` expands to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Expansion {
    /// A named type the call builds: its structure, with the arguments in.
    Nominal {
        /// What kind of type.
        kind: NominalKind,
        /// Its structure: a [`TyKind::Shape`] or [`TyKind::Enum`], or the
        /// trait or world as written.
        body: TyId,
    },
    /// The call gives another type.
    Alias(TyId),
    /// A `#[cyallo::runtime]` type, which the runtime provides.
    Native,
    /// The body branches on its parameters or runs code, so the call stays
    /// as written (Q26.1).
    Stuck,
}

impl Builder<'_> {
    /// Expands every call in the table, and the calls those expansions
    /// contain, until none is left or the fuel runs out.
    pub(super) fn expand_all(&mut self) {
        self.record_uses();
        // Each type-building `fn`'s body once, with its parameters as they
        // are, so a body that gives no type is reported even if nothing
        // calls it. With no arguments, substitution leaves it unchanged.
        let mut defs: Vec<DefId> = self
            .table
            .routines
            .iter()
            .filter(|(_, sig)| sig.builds_type)
            .map(|(&def, _)| def)
            .collect();
        defs.sort_by_key(|def| (def.file, def.item.index()));
        // Those that run code wait until the others show that every type
        // written out ends.
        let runs: Vec<DefId> = defs.extract_if(.., |def| self.computes(*def)).collect();
        for def in defs {
            self.expand(def, &[]);
        }
        let mut work: Vec<(TyId, FileId, Span)> = self
            .table
            .written
            .iter()
            .filter(|(_, ty)| {
                matches!(
                    self.table.kind(**ty),
                    TyKind::Apply { .. } | TyKind::InRange { .. }
                )
            })
            .map(|(&(file, ty), &id)| (id, file, self.hir(file).ty(ty).span))
            .collect();
        // The map's order is arbitrary; expand in source order.
        work.sort_by_key(|&(id, file, span)| (std::cmp::Reverse((file, span.start)), id));
        self.expand_queue(work);
        for def in runs {
            self.expand(def, &[]);
        }
    }

    /// Expands every call that checking made and nothing has looked into,
    /// as an inferred `B(&i64)`, and the calls inside those, so that every
    /// type later stages meet has its structure. A call with an inference
    /// variable in it stays: no body keeps one.
    pub(super) fn expand_reached(&mut self) {
        let work: Vec<(TyId, FileId, Span)> = self
            .table
            .ids()
            .filter(|&ty| !self.table.has_var(ty) && !self.table.expansions.contains_key(&ty))
            .filter_map(|ty| match self.table.kind(ty) {
                TyKind::Apply { def, .. } => {
                    let span = self.hir(def.file).item(def.item).span;
                    Some((ty, def.file, span))
                }
                TyKind::InRange { start, end, .. } => {
                    let (file, span) = start.or(*end).and_then(|end| self.written_at(end))?;
                    Some((ty, file, span))
                }
                _ => None,
            })
            .collect();
        self.expand_queue(work);
    }

    /// Expands the calls in `work`, last first, each with where to report
    /// what goes wrong with it, and then those their bodies contain. A call
    /// that runs code waits until the others show that every type written
    /// out ends.
    fn expand_queue(&mut self, mut work: Vec<(TyId, FileId, Span)>) {
        let mut fuel = FUEL;
        let mut depth = HashMap::default();
        let mut runs: Vec<(TyId, FileId, Span)> = Vec::new();
        let mut checked = false;
        loop {
            let (ty, file, span) = if let Some(call) = work.pop() {
                if let TyKind::Apply { def, .. } = self.table.kind(call.0)
                    && self.computes(*def)
                {
                    runs.push(call);
                    continue;
                }
                call
            } else {
                if !std::mem::replace(&mut checked, true) {
                    self.check_finite();
                }
                match runs.pop() {
                    Some(call) => call,
                    None => break,
                }
            };
            if self.table.expansions.contains_key(&ty) {
                continue;
            }
            if self.nesting(ty, &mut depth) > MAX_NESTING {
                self.errors.push(AirError::TypeTooDeep { file, span });
                self.table.record_expansion(ty, Expansion::Stuck);
                continue;
            }
            if fuel == 0 {
                self.errors.push(AirError::TypeFuel { file, span });
                return;
            }
            fuel -= 1;
            let expansion = match self.table.kind(ty).clone() {
                TyKind::Apply { def, args } => self.expand(def, &args),
                TyKind::InRange { base, start, end } => match self.in_range(base, start, end) {
                    Some(to) => Expansion::Alias(to),
                    None => Expansion::Stuck,
                },
                _ => continue,
            };
            let inside = match expansion {
                Expansion::Nominal { body, .. } => Some(body),
                Expansion::Alias(to) => Some(to),
                Expansion::Native | Expansion::Stuck => None,
            };
            self.table.record_expansion(ty, expansion);
            // The calls inside, which have the same origin to report at.
            if let Some(inside) = inside {
                self.calls_in(
                    inside,
                    &mut crate::sink::Map::new(&mut work, |call| (call, file, span)),
                );
                // A type that a run made may close a cycle.
                checked = false;
            }
        }
    }

    /// Which `const` parameters each type-building `fn`'s body uses: every
    /// name that resolves to one, inside the body (Q46.1). Zig keys a type
    /// on what its declaration uses; a body that runs statements counts
    /// what any of them uses, which may keep two calls apart that Zig
    /// would merge.
    fn record_uses(&mut self) {
        let mut bodies: HashMap<DefId, Span> = HashMap::default();
        for (&def, sig) in &self.table.routines {
            if !sig.builds_type {
                continue;
            }
            let hir = self.hir(def.file);
            if let ItemKind::Routine(routine) = hir.item(def.item).kind
                && let Some(body) = routine.body
            {
                bodies.insert(def, hir.expr(body).span);
            }
        }
        let mut uses: HashMap<DefId, u64> = bodies.keys().map(|&def| (def, 0)).collect();
        let mut note = |res: &Res, file: FileId, span: Span| {
            let &Res::Local(Local::ConstParam { def, index }) = res else {
                return;
            };
            let Some(body) = bodies.get(&def) else {
                return;
            };
            if def.file != file || span.start < body.start || span.end > body.end {
                return;
            }
            if let Some(bits) = uses.get_mut(&def) {
                // Past the tracked positions, `body_uses` answers true.
                if index < u64::BITS {
                    *bits |= 1 << index;
                }
            }
        };
        for (&(file, expr), res) in &self.resolution.exprs {
            note(res, file, self.hir(file).expr(expr).span);
        }
        for (&(file, ty), res) in &self.resolution.types {
            note(res, file, self.hir(file).ty(ty).span);
        }
        for (&(file, literal, _), res) in &self.resolution.shorthands {
            note(res, file, self.hir(file).expr(literal).span);
        }
        self.table.uses = uses;
    }

    /// How deeply calls nest in `ty`'s arguments.
    fn nesting(&self, ty: TyId, memo: &mut HashMap<TyId, u32>) -> u32 {
        if let Some(&n) = memo.get(&ty) {
            return n;
        }
        let n = match self.table.kind(ty) {
            TyKind::Apply { args, .. } => {
                1 + args
                    .iter()
                    .filter_map(|a| match a {
                        TyArg::Ty(t) => Some(*t),
                        _ => None,
                    })
                    .map(|t| self.nesting(t, memo))
                    .max()
                    .unwrap_or(0)
            }
            kind => children(kind)
                .map(|t| self.nesting(t, memo))
                .max()
                .unwrap_or(0),
        };
        memo.insert(ty, n);
        n
    }

    /// Every call inside `ty`, itself included.
    fn calls_in(&self, ty: TyId, out: &mut impl Extend<TyId>) {
        let kind = self.table.kind(ty);
        if matches!(kind, TyKind::Apply { .. } | TyKind::InRange { .. }) {
            out.extend([ty]);
        }
        for child in children(kind) {
            self.calls_in(child, out);
        }
    }

    /// True if the body of the type-building `fn` `def` computes: it runs
    /// statements or branches, so a call of it is run, not substituted
    /// (Q44.8).
    pub(super) fn computes(&self, def: DefId) -> bool {
        let file = def.file;
        let ItemKind::Routine(routine) = self.hir(file).item(def.item).kind else {
            return false;
        };
        let Some(body) = routine.body else {
            return false;
        };
        let ExprKind::Block { stmts, tail, .. } = self.hir(file).expr(body).kind else {
            return false;
        };
        if !stmts.is_empty() {
            return true;
        }
        tail.is_some_and(|tail| match self.hir(file).expr(tail).kind {
            ExprKind::Type(_) | ExprKind::Path(_) | ExprKind::Tuple(_) | ExprKind::Lit(_) => false,
            // A call of a type-building `fn` is a type; one of any other
            // routine, as `core::marker::without`, runs.
            ExprKind::Call { callee, .. } => !matches!(
                self.resolution.exprs.get(&(file, callee)),
                Some(Res::Def(callee)) if self.table.routines.get(callee).is_some_and(|s| s.builds_type)
            ),
            _ => true,
        })
    }

    /// Expands one call of the type-building `fn` `def`.
    pub(super) fn expand(&mut self, def: DefId, args: &[TyArg]) -> Expansion {
        let file = def.file;
        let ItemKind::Routine(routine) = self.hir(file).item(def.item).kind else {
            return Expansion::Stuck;
        };
        let Some(body) = routine.body else {
            return Expansion::Native;
        };
        let ExprKind::Block { tail, .. } = self.hir(file).expr(body).kind else {
            return Expansion::Stuck;
        };
        // A body that runs statements first, or calls a routine on type
        // values, is run by the value evaluator.
        if self.computes(def) {
            return self.expand_by_running(def, args);
        }
        let Some(tail) = tail else {
            self.not_type(def, file, routine.name.span);
            return Expansion::Stuck;
        };
        let subst = Subst::new(self, def, args);
        let tail_node = *self.hir(file).expr(tail);
        match tail_node.kind {
            ExprKind::Type(ty) => {
                let written = self.ty(file, ty);
                let kind = match self.hir(file).ty(ty).kind {
                    TypeKind::Shape { kind, .. } => Some(match kind {
                        ShapeKind::Record => NominalKind::Record,
                        ShapeKind::Object => NominalKind::Object,
                        ShapeKind::Dynamic => NominalKind::Dynamic,
                    }),
                    TypeKind::Enum { .. } => Some(NominalKind::Enum),
                    TypeKind::Trait { .. } => Some(NominalKind::Trait),
                    TypeKind::World(_) => Some(NominalKind::World),
                    _ => None,
                };
                match kind {
                    // A trait or world keeps its members as written.
                    Some(kind @ (NominalKind::Trait | NominalKind::World)) => Expansion::Nominal {
                        kind,
                        body: written,
                    },
                    Some(kind) => Expansion::Nominal {
                        kind,
                        body: self.subst(&subst, written),
                    },
                    None => Expansion::Alias(self.subst(&subst, written)),
                }
            }
            ExprKind::Path(_) | ExprKind::Call { .. } | ExprKind::Tuple(_) => {
                match self.expr_type(file, tail) {
                    Some(ty) => Expansion::Alias(self.subst(&subst, ty)),
                    None => {
                        self.not_type(def, file, tail_node.span);
                        Expansion::Stuck
                    }
                }
            }
            ExprKind::Lit(_) => {
                self.not_type(def, file, tail_node.span);
                Expansion::Stuck
            }
            // `if`, `match` and the rest branch or run code.
            _ => self.expand_by_running(def, args),
        }
    }

    /// Expands a call by running its body as bytecode (Q44.8). A body
    /// that ends with a record, object, view or enum it writes makes a new
    /// type; any other type it gives is an alias. Where the body decides
    /// something about a generic parameter, or a value argument isn't
    /// known, the call stays as written.
    fn expand_by_running(&mut self, def: DefId, args: &[TyArg]) -> Expansion {
        let ty = match self.run_type_fn(def, args) {
            super::comptime::Outcome::Value(super::Value::Type(ty)) => ty,
            super::comptime::Outcome::Built(template, given_up) => {
                let subst = Subst::new(self, def, args);
                let ty = self.subst(&subst, template);
                let at = (def.file, self.routine_name_span(def));
                match self.give_up_reporting(ty, given_up, at) {
                    Some(ty) => ty,
                    None => return Expansion::Stuck,
                }
            }
            super::comptime::Outcome::Value(_) => {
                let span = self.routine_name_span(def);
                self.not_type(def, def.file, span);
                return Expansion::Stuck;
            }
            super::comptime::Outcome::Stuck | super::comptime::Outcome::None => {
                return Expansion::Stuck;
            }
        };
        match self.table.kind(ty) {
            TyKind::Shape { kind, .. } => Expansion::Nominal {
                kind: match kind {
                    ShapeKind::Record => NominalKind::Record,
                    ShapeKind::Object => NominalKind::Object,
                    ShapeKind::Dynamic => NominalKind::Dynamic,
                },
                body: ty,
            },
            TyKind::Enum(..) => Expansion::Nominal {
                kind: NominalKind::Enum,
                body: ty,
            },
            _ => Expansion::Alias(ty),
        }
    }

    /// `ty` with the markers `given_up` given up too, as a host routine
    /// such as `core::marker::without` gave them up while a run made it
    /// (Q34.4). Only a record, object, view or enum written in place can
    /// give one up; any other type is reported at `at`, once however many
    /// instances make it.
    pub(super) fn give_up_reporting(
        &mut self,
        ty: TyId,
        given_up: GivenUp,
        (file, span): (FileId, Span),
    ) -> Option<TyId> {
        if given_up.is_empty() {
            return Some(ty);
        }
        let kind = match self.table.kind(ty).clone() {
            TyKind::Shape {
                kind,
                site,
                fields,
                open,
                given_up: had,
            } => TyKind::Shape {
                kind,
                site,
                fields,
                open,
                given_up: had.union(given_up),
            },
            TyKind::Enum(variants, had, site) => TyKind::Enum(variants, had.union(given_up), site),
            TyKind::Error => return None,
            _ => {
                let error = AirError::WithoutNamedType { file, span, ty };
                if !self.errors.contains(&error) {
                    self.errors.push(error);
                }
                return None;
            }
        };
        Some(self.table.intern(kind))
    }

    /// Reports that `def`'s body gives no type, once however often it is
    /// expanded.
    fn not_type(&mut self, def: DefId, file: FileId, span: Span) {
        if self.bad_bodies.insert(def) {
            self.errors.push(AirError::TypeFnNotType { file, span });
        }
    }

    /// `ty` with the parameters of the call that `subst` describes
    /// replaced by its arguments.
    pub(super) fn subst(&mut self, subst: &Subst, ty: TyId) -> TyId {
        let kind = self.table.kind(ty).clone();
        if let TyKind::ConstParam { def, index } = kind
            && def == subst.def
        {
            return match subst.args.get(index as usize) {
                Some(TyArg::Ty(arg)) => *arg,
                _ => ty,
            };
        }
        // Left as written it would be a type nothing checks, so the call
        // gets none. One on a type named outright is resolved before any
        // body.
        if let TyKind::Deferred(file, written) = kind
            && subst.full
            && self.goes_through(subst, file, written)
        {
            let span = self.hir(file).ty(written).span;
            self.report_once(AirError::ProjectionInBuiltType { file, span });
            return self.error();
        }
        let mut with = With {
            builder: self,
            subst,
        };
        match fold_kind(kind, &mut with) {
            Some(new) => self.table.intern(new),
            None => ty,
        }
    }

    /// True if the path written at `written` goes through a parameter of
    /// the call being expanded: `T::Item` or `<T as Tr>::Item`.
    fn goes_through(&mut self, subst: &Subst, file: FileId, written: TypeId) -> bool {
        match self.hir(file).ty(written).kind {
            TypeKind::Qualified {
                self_ty, trait_ref, ..
            } => {
                let parts = [self.ty(file, self_ty), self.ty(file, trait_ref)];
                parts
                    .iter()
                    .any(|&part| self.names_param_of(subst.def, part))
            }
            // A path resolution left to checking starts with a parameter,
            // unless it names what it starts with.
            _ => matches!(
                self.resolution.types.get(&(file, written)),
                Some(Res::Deferred { base: None })
            ),
        }
    }

    /// True if `ty` names a `const` parameter of `def`.
    fn names_param_of(&self, def: DefId, ty: TyId) -> bool {
        match self.table.kind(ty) {
            TyKind::ConstParam { def: of, .. } => *of == def,
            kind => children(kind).any(|t| self.names_param_of(def, t)),
        }
    }

    /// One argument of a call inside the body.
    fn subst_arg(&mut self, subst: &Subst, arg: TyArg) -> TyArg {
        match arg {
            TyArg::Ty(t) => TyArg::Ty(self.subst(subst, t)),
            TyArg::Value(w) => self.subst_arg_value(subst, w),
            TyArg::Region(r) => TyArg::Region(subst.region(r)),
        }
    }

    /// An array length: as [`Builder::subst_arg_value`].
    fn subst_value(&mut self, subst: &Subst, len: Written) -> Written {
        match self.subst_arg_value(subst, len) {
            TyArg::Value(arg) => arg,
            _ => len,
        }
    }

    /// A value written in the body, an array's length or a call's argument:
    /// a value parameter of the call becomes its argument, as `N` in
    /// `Buf(N)`, and an expression that computes from the parameters, as
    /// `N as usize`, becomes that expression for the call's arguments,
    /// which checking evaluates (Q44.10).
    fn subst_arg_value(&mut self, subst: &Subst, written: Written) -> TyArg {
        if let Some(arg) = subst.value_param(self, written) {
            return arg.clone();
        }
        match written {
            Written::Expr(file, expr)
                if subst.full && self.table.reads_params.get(&written) == Some(&subst.def) =>
            {
                let applied = Applied {
                    file,
                    expr,
                    def: subst.def,
                    args: subst.args.clone(),
                };
                TyArg::Value(Written::Applied(self.table.intern_applied(applied)))
            }
            // Made by an earlier expansion, with arguments that may name
            // this call's parameters.
            Written::Applied(id) => {
                let applied = self.table.applied(id).clone();
                let args: Arc<[TyArg]> = applied
                    .args
                    .iter()
                    .cloned()
                    .map(|arg| self.subst_arg(subst, arg))
                    .collect();
                if args == applied.args {
                    return TyArg::Value(written);
                }
                let id = self.table.intern_applied(Applied { args, ..applied });
                TyArg::Value(Written::Applied(id))
            }
            _ => TyArg::Value(written),
        }
    }
}

/// The call being expanded: its `fn`, arguments, and lifetime parameters.
pub(super) struct Subst {
    def: DefId,
    args: Arc<[TyArg]>,
    /// True if there is an argument for each parameter: a call, rather
    /// than the body expanded with its parameters as they are.
    full: bool,
    /// Each lifetime parameter's name, and its position.
    lifetimes: Vec<(Symbol, usize)>,
}

impl Subst {
    pub(super) fn new(builder: &mut Builder<'_>, def: DefId, args: &[TyArg]) -> Self {
        let mut lifetimes = Vec::new();
        let mut full = false;
        if let ItemKind::Routine(routine) = builder.hir(def.file).item(def.item).kind {
            let params = builder.hir(def.file).list(routine.params);
            full = !args.is_empty() && args.len() == params.len();
            for (i, param) in params.iter().enumerate() {
                if let ParamKind::Lifetime(l) = param.kind {
                    lifetimes.push((builder.region_name(def.file, l.span), i));
                }
            }
        }
        Self {
            def,
            args: args.into(),
            full,
            lifetimes,
        }
    }

    /// A lifetime: a lifetime parameter of the call becomes its argument.
    fn region(&self, region: Region) -> Region {
        if let Region::Named(name) = region
            && let Some(&(_, at)) = self.lifetimes.iter().find(|(n, _)| *n == name)
            && let Some(TyArg::Region(arg)) = self.args.get(at)
        {
            return arg.clone();
        }
        region
    }

    /// The argument for `written` if it names one of the call's value
    /// parameters.
    fn value_param<'a>(&'a self, builder: &Builder<'_>, written: Written) -> Option<&'a TyArg> {
        let res = match written {
            Written::Expr(file, expr) => builder.resolution.exprs.get(&(file, expr)),
            Written::Path(file, ty) => builder.resolution.types.get(&(file, ty)),
            Written::Count(_) | Written::Applied(_) => None,
        };
        match res {
            Some(&Res::Local(Local::ConstParam { def, index })) if def == self.def => {
                self.args.get(index as usize)
            }
            _ => None,
        }
    }
}

/// The types directly inside a type, not through calls' arguments, in
/// order. An iterator over the type's own lists, so walking a type
/// allocates nothing.
pub fn children(kind: &TyKind) -> impl Iterator<Item = TyId> + '_ {
    // Each kind keeps its children in at most these places; the others
    // stay empty.
    let mut ids: &[TyId] = &[];
    let mut one: Option<TyId> = None;
    let mut args: &[TyArg] = &[];
    let mut constraints: &[(Symbol, TyId)] = &[];
    let mut fields: &[FieldTy] = &[];
    let mut variants: &[(Symbol, Option<TyId>)] = &[];
    match kind {
        TyKind::Tuple(items) | TyKind::Dyn(items, _) | TyKind::Bounds(items) => ids = items,
        TyKind::Array { elem, .. }
        | TyKind::Slice(elem)
        | TyKind::InRange { base: elem, .. }
        | TyKind::Projection { base: elem, .. } => one = Some(*elem),
        TyKind::Ref { inner, .. } | TyKind::Pointer { inner, .. } | TyKind::Maybe(inner) => {
            one = Some(*inner)
        }
        TyKind::Apply { args: list, .. } => args = list,
        TyKind::Constrained {
            base,
            constraints: list,
        } => {
            one = Some(*base);
            constraints = list;
        }
        TyKind::Shape { fields: list, .. } => fields = list,
        TyKind::Enum(list, ..) => variants = list,
        TyKind::Routine { params, ret, .. } => {
            ids = params;
            one = Some(*ret);
        }
        TyKind::Error
        | TyKind::Prim(_)
        | TyKind::Ranged(_)
        | TyKind::Named(_)
        | TyKind::Const(_)
        | TyKind::Param { .. }
        | TyKind::ConstParam { .. }
        | TyKind::SelfTy(_)
        | TyKind::Deferred(..)
        | TyKind::Inline(..)
        | TyKind::Var(_)
        | TyKind::Literal(_)
        | TyKind::Unknown => {}
    }
    ids.iter()
        .copied()
        .chain(one)
        .chain(args.iter().filter_map(|a| match a {
            TyArg::Ty(t) => Some(*t),
            _ => None,
        }))
        .chain(constraints.iter().map(|&(_, t)| t))
        .chain(fields.iter().map(|f| f.ty))
        .chain(variants.iter().filter_map(|&(_, p)| p))
}

/// Puts new parts into a type: what every walk that rebuilds types says
/// about the parts, so that [`fold_kind`] alone knows where they are.
pub(super) trait TypeFold {
    fn ty(&mut self, ty: TyId) -> TyId;

    fn arg(&mut self, arg: &TyArg) -> TyArg {
        match arg {
            TyArg::Ty(t) => TyArg::Ty(self.ty(*t)),
            TyArg::Value(_) | TyArg::Region(_) => arg.clone(),
        }
    }

    fn length(&mut self, len: Written) -> Written {
        len
    }

    fn region(&mut self, region: Region) -> Region {
        region
    }
}

/// `kind` with each of its parts put through `fold`; `None` for a kind
/// that has no parts.
pub(super) fn fold_kind(kind: TyKind, fold: &mut impl TypeFold) -> Option<TyKind> {
    let all = |fold: &mut dyn FnMut(TyId) -> TyId, items: &[TyId]| -> Arc<[TyId]> {
        items.iter().map(|&t| fold(t)).collect()
    };
    Some(match kind {
        TyKind::Tuple(items) => TyKind::Tuple(all(&mut |t| fold.ty(t), &items)),
        TyKind::Dyn(bounds, region) => TyKind::Dyn(all(&mut |t| fold.ty(t), &bounds), region),
        TyKind::Bounds(bounds) => TyKind::Bounds(all(&mut |t| fold.ty(t), &bounds)),
        TyKind::Maybe(inner) => TyKind::Maybe(fold.ty(inner)),
        TyKind::Projection { base, name } => TyKind::Projection {
            base: fold.ty(base),
            name,
        },
        TyKind::Array { elem, len } => TyKind::Array {
            elem: fold.ty(elem),
            len: fold.length(len),
        },
        TyKind::Slice(elem) => TyKind::Slice(fold.ty(elem)),
        TyKind::InRange { base, start, end } => TyKind::InRange {
            base: fold.ty(base),
            start: start.map(|start| fold.length(start)),
            end: end.map(|end| fold.length(end)),
        },
        TyKind::Ref {
            region,
            mutable,
            inner,
        } => TyKind::Ref {
            region: fold.region(region),
            mutable,
            inner: fold.ty(inner),
        },
        TyKind::Pointer { kind, inner } => TyKind::Pointer {
            kind,
            inner: fold.ty(inner),
        },
        TyKind::Apply { def, args } => TyKind::Apply {
            def,
            args: args.iter().map(|a| fold.arg(a)).collect(),
        },
        TyKind::Constrained { base, constraints } => TyKind::Constrained {
            base: fold.ty(base),
            constraints: constraints.iter().map(|&(n, t)| (n, fold.ty(t))).collect(),
        },
        TyKind::Shape {
            kind,
            site,
            fields,
            open,
            given_up,
        } => TyKind::Shape {
            kind,
            site,
            given_up,
            fields: fields
                .iter()
                .map(|f| FieldTy {
                    ty: fold.ty(f.ty),
                    ..f.clone()
                })
                .collect(),
            open,
        },
        TyKind::Enum(variants, given_up, site) => TyKind::Enum(
            variants
                .iter()
                .map(|&(n, payload)| (n, payload.map(|p| fold.ty(p))))
                .collect(),
            given_up,
            site,
        ),
        TyKind::Routine { kind, params, ret } => TyKind::Routine {
            kind,
            params: all(&mut |t| fold.ty(t), &params),
            ret: fold.ty(ret),
        },
        TyKind::Error
        | TyKind::Prim(_)
        | TyKind::Ranged(_)
        | TyKind::Named(_)
        | TyKind::Const(_)
        | TyKind::Param { .. }
        | TyKind::ConstParam { .. }
        | TyKind::SelfTy(_)
        | TyKind::Deferred(..)
        | TyKind::Inline(..)
        | TyKind::Var(_)
        | TyKind::Literal(_)
        | TyKind::Unknown => return None,
    })
}

/// A call's arguments put into its body's types.
struct With<'a, 'b> {
    builder: &'a mut Builder<'b>,
    subst: &'a Subst,
}

impl TypeFold for With<'_, '_> {
    fn ty(&mut self, ty: TyId) -> TyId {
        self.builder.subst(self.subst, ty)
    }

    fn arg(&mut self, arg: &TyArg) -> TyArg {
        self.builder.subst_arg(self.subst, arg.clone())
    }

    fn length(&mut self, len: Written) -> Written {
        self.builder.subst_value(self.subst, len)
    }

    fn region(&mut self, region: Region) -> Region {
        self.subst.region(region)
    }
}
