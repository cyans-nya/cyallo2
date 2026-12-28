//! Stage 3b: `impl`s and traits in bodies.
//!
//! A method call `x.m(..)` looks at the receiver's type, then at what it
//! points to, through `&`, `gc`, `frozen gc`, `rc` and `Box` (Q35.6): at
//! each step, first the type's own methods, then those of the traits it
//! implements (Q35.5). A path `Point::new` finds an associated routine the
//! same way. A call of a trait member, as the desugared `for` and `?`
//! make, finds the `impl` for the type its arguments give.
//!
//! Matching an `impl` is a probe: its generic parameters become fresh
//! variables, its self type (and trait, if one is asked for) is unified with
//! the type at hand, and if that fails the variables are restored. A
//! generic parameter's trait bounds are checked the same way, so a blanket
//! `impl[I: Iterator] IntoIterator for I` applies only to iterators. A
//! primitive type implements the comparison traits, the operator traits and
//! `Step` by built-in rules (Q23.7).
//!
//! An associated `const` of a trait, as `Self::Item` in a signature, is the
//! value the matching `impl` gives it.
//!
//! A method is looked for in inherent `impl`s, then in the traits in scope
//! (Q35.5); a name two traits give is an error.

mod coherence;
mod implements;
mod instantiate;
mod members;
mod overload;
mod project;

pub(in crate::types::check) use overload::{Candidate, ImplFor, Lookup};

use crate::types::{GenericSig, Region};
use cyallo_hir::LangDecl;
use cyallo_hir::hir::SelfMode;
use cyallo_hir::hir::{
    ExprKind, GenericParam, GenericParamKind, ItemKind, List, SegmentName, TypeKind,
};
use cyallo_hir::{ExprId, Hir, ItemId, TypeId};
use cyallo_lexer::{Span, Symbol};
use rustc_hash::FxHashMap as HashMap;
use std::rc::Rc;
use std::sync::Arc;

use super::{AirError, Checker, VarKind};
use crate::prim::{Prim, PrimClass};
use crate::program::FileId;
use crate::res::{DefId, Local, Res};
use crate::types::eval::{Subst, children};
use crate::types::{Builder, Constraint, ParamSig, TyArg, TyId, TyKind, Written};

/// How a type implements a trait: `Some(Some(impl))` by an `impl` item,
/// with the `impl`s that met its own bounds, `Some(None)` by a bound, a
/// built-in rule or a type not known yet, and `None` if it doesn't.
pub(in crate::types) type Selected = Option<Option<(DefId, Vec<crate::types::Chosen>)>>;

/// How many `impl`s deep a bound may lean on another `impl`'s bounds
/// before the search gives up. A goal that is its own subgoal is found
/// by the goal stack, so this only stops a chain of distinct goals that
/// keeps growing; running out means the bound does not hold.
const MAX_GOAL_DEPTH: u32 = 64;

/// The traits an operator calls (Q35), whose methods may be `proc`s on
/// data that isn't plain (Q35.4).
const OPERATOR_TRAITS: [LangDecl; 30] = [
    LangDecl::Add,
    LangDecl::Sub,
    LangDecl::Mul,
    LangDecl::Div,
    LangDecl::Rem,
    LangDecl::BitAnd,
    LangDecl::BitOr,
    LangDecl::BitXor,
    LangDecl::Shl,
    LangDecl::Shr,
    LangDecl::Neg,
    LangDecl::Not,
    LangDecl::AddAssign,
    LangDecl::SubAssign,
    LangDecl::MulAssign,
    LangDecl::DivAssign,
    LangDecl::RemAssign,
    LangDecl::BitAndAssign,
    LangDecl::BitOrAssign,
    LangDecl::BitXorAssign,
    LangDecl::ShlAssign,
    LangDecl::ShrAssign,
    LangDecl::Index,
    LangDecl::IndexMut,
    LangDecl::PartialEq,
    LangDecl::Eq,
    LangDecl::PartialOrd,
    LangDecl::Ord,
    LangDecl::Deref,
    LangDecl::DerefMut,
];

/// A parameter in the brackets of an `impl`.
#[derive(Clone, Copy)]
struct ImplParam {
    def: DefId,
    index: u32,
}

impl Builder<'_> {
    /// Checks every trait `impl`'s members against the trait's `fn` or
    /// `proc`.
    pub(in crate::types) fn check_impl_members(&mut self, cx: &super::Context<'_>) {
        for index in 0..self.impls.all.len() {
            let def = self.impls.all[index].def;
            let mut checker = Checker::new(self, cx, def, None);
            checker.check_member_kinds(index);
            checker.check_obligations(index);
            checker.check_overlap(index);
        }
    }
}

/// One `impl` block.
#[derive(Clone, Debug)]
pub(in crate::types) struct ImplEntry {
    /// The `impl` item.
    pub def: DefId,
    /// Its self type, with its generic parameters as written.
    pub self_ty: TyId,
    /// The trait's item, for a trait `impl`.
    pub trait_def: Option<DefId>,
    /// The trait as written, `Iterator` or `From(T)`.
    pub trait_ty: Option<TyId>,
    /// Its members.
    pub members: Vec<ItemId>,
}

/// What the head of a self type is, to find `impl`s quickly.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(in crate::types) enum Head {
    /// A named type or a call: its item.
    Def(DefId),
    /// A primitive type.
    Prim(Prim),
    /// A slice, `[]T`.
    Slice,
    /// An array, `[N]T`.
    Array,
    /// A pointer of one kind, `weak gc T`.
    Pointer(crate::types::PointerKind),
}

/// A trait's members, and the traits it requires, as written.
pub(in crate::types) type TraitParts = (Rc<[ItemId]>, Rc<[TyId]>);

/// Every `impl`, indexed by the head of its self type.
#[derive(Debug, Default)]
pub(in crate::types) struct Impls {
    pub all: Vec<std::rc::Rc<ImplEntry>>,
    pub by_head: HashMap<Head, std::rc::Rc<[usize]>>,
    /// `impl`s whose self type is a generic parameter, as a blanket `impl`.
    pub blanket: std::rc::Rc<[usize]>,
}

/// The `impl`s that might be for a type: those with its head, then the
/// blanket ones. The lists are shared with [`Impls`], so this copies none.
pub(in crate::types) struct Candidates {
    head: Option<std::rc::Rc<[usize]>>,
    blanket: std::rc::Rc<[usize]>,
}

impl Candidates {
    /// The indices into [`Impls::all`], head ones first.
    pub(in crate::types) fn iter(&self) -> impl Iterator<Item = usize> + '_ {
        let head: &[usize] = self.head.as_deref().unwrap_or_default();
        head.iter().chain(self.blanket.iter()).copied()
    }
}

impl Builder<'_> {
    /// Collects every `impl` in the program.
    pub(in crate::types) fn collect_impls(&mut self) {
        let mut impls = Impls::default();
        // Built here, then shared: once per program.
        let mut by_head: HashMap<Head, Vec<usize>> = HashMap::default();
        let mut blanket = Vec::new();
        for index in 0..self.program.files.len() {
            let file = FileId(crate::program::to_index(index));
            let program = self.program;
            for item in program.file(file).hir.item_ids() {
                let ItemKind::Impl {
                    generics,
                    trait_ref,
                    self_ty,
                    items,
                } = self.program.file(file).hir.item(item).kind
                else {
                    continue;
                };
                let def = DefId { file, item };
                let self_ty = self.ty(file, self_ty);
                let trait_ty = trait_ref.map(|t| self.ty(file, t));
                let trait_def = trait_ty.and_then(|t| match self.table.kind(t) {
                    TyKind::Named(d) => Some(*d),
                    TyKind::Apply { def, .. } => Some(*def),
                    TyKind::Constrained { base, .. } => match self.table.kind(*base) {
                        TyKind::Named(d) => Some(*d),
                        TyKind::Apply { def, .. } => Some(*def),
                        _ => None,
                    },
                    _ => None,
                });
                let hir = &self.program.file(file).hir;
                let entry = ImplEntry {
                    def,
                    self_ty,
                    trait_def,
                    trait_ty,
                    members: hir.list(items).to_vec(),
                };
                self.check_constrained(def, generics, self_ty, trait_ty);
                self.require_of_params(def, generics);
                let at = impls.all.len();
                match head(self.table.kind(self_ty)) {
                    Some(h) => by_head.entry(h).or_default().push(at),
                    None => blanket.push(at),
                }
                impls.all.push(std::rc::Rc::new(entry));
            }
        }
        impls.by_head = by_head.into_iter().map(|(h, at)| (h, at.into())).collect();
        impls.blanket = blanket.into();
        self.impls = impls;
        for (&decl, &def) in &self.lang.decls {
            let given = Prim::ALL
                .iter()
                .copied()
                .filter(|&p| implements::builtin_rule(decl, p))
                .map(|p| (def, p));
            self.table.builtin_impls.extend(given);
            if implements::ranged_rule(decl) {
                self.table.ranged_impls.insert(def);
            }
        }
    }

    /// Records the traits the `impl` `def` asks of its parameters, for
    /// lowering to choose among `impl`s by.
    fn require_of_params(&mut self, def: DefId, generics: List<GenericParam>) {
        let program = self.program;
        let mut required = Vec::new();
        for (index, param) in (0..).zip(program.file(def.file).hir.list(generics)) {
            let GenericParamKind::Type {
                bound: Some(bound), ..
            } = param.kind
            else {
                continue;
            };
            let bound = self.ty(def.file, bound);
            let mut traits = Vec::new();
            self.table.bound_traits(bound, &mut traits);
            for t in traits {
                let (TyKind::Named(d) | TyKind::Apply { def: d, .. }) = self.table.kind(t) else {
                    continue;
                };
                let (d, t) = (*d, t);
                let marker = super::marker::Marker::ALL
                    .into_iter()
                    .any(|m| self.lang.decl(m.decl()) == Some(d));
                if !marker {
                    required.push((index, t));
                }
            }
        }
        if !required.is_empty() {
            self.table.impl_requirements.insert(def, required.into());
        }
    }

    /// Reports a parameter of the `impl` `def` that neither its self type
    /// nor its trait names, so no use could say what it is (Rust's E0207).
    /// A type is named wherever it is written; a value only as a whole
    /// length or argument, for `N + 1` doesn't say what `N` is. A
    /// constraint in a bound, as `I: Iterator[Item = T]`, names one too.
    fn check_constrained(
        &mut self,
        def: DefId,
        generics: List<GenericParam>,
        self_ty: TyId,
        trait_ty: Option<TyId>,
    ) {
        let program = self.program;
        let params = program.file(def.file).hir.list(generics);
        for (index, param) in (0..).zip(params) {
            let GenericParamKind::Type { name, .. } = param.kind else {
                continue;
            };
            if !self.generic_is_type(def, index) {
                self.table.impl_values.insert((def, index));
            }
            let wanted = ImplParam { def, index };
            if self.names(self_ty, wanted) || trait_ty.is_some_and(|t| self.names(t, wanted)) {
                continue;
            }
            let constrained = params.iter().any(|other| {
                let GenericParamKind::Type {
                    bound: Some(bound), ..
                } = other.kind
                else {
                    return false;
                };
                let bound = self.ty(def.file, bound);
                self.constraint_names(bound, wanted)
            });
            if !constrained {
                self.errors.push(AirError::UnconstrainedParam {
                    file: def.file,
                    span: param.span,
                    name: name.name,
                });
            }
        }
    }

    /// True if `ty` may name `wanted`: it does, or it holds a part that
    /// can't be read here (still as written, or already in error).
    fn names(&self, ty: TyId, wanted: ImplParam) -> bool {
        let value = |w: &Written| self.value_names(*w, wanted);
        match self.table.kind(ty) {
            TyKind::Param { def, index } => *def == wanted.def && *index == wanted.index,
            TyKind::Deferred(..) | TyKind::Unknown | TyKind::Error => true,
            TyKind::Projection { base, .. } => self.names(*base, wanted),
            TyKind::Array { elem, len } => value(len) || self.names(*elem, wanted),
            kind @ TyKind::Apply { args, .. } => {
                args.iter()
                    .any(|a| matches!(a, TyArg::Value(w) if value(w)))
                    || children(kind).any(|t| self.names(t, wanted))
            }
            kind => children(kind).any(|t| self.names(t, wanted)),
        }
    }

    /// True if the value written as `value` is `wanted` and nothing else.
    fn value_names(&self, value: Written, wanted: ImplParam) -> bool {
        let res = match value {
            // Only a path resolves; an expression computed from one, as
            // `N + 1`, doesn't.
            Written::Expr(file, expr) => self.resolution.exprs.get(&(file, expr)),
            Written::Path(file, ty) => self.resolution.types.get(&(file, ty)),
            Written::Count(_) | Written::Applied(_) => None,
        };
        matches!(
            res,
            Some(&Res::Local(Local::GenericParam { def, index }))
                if def == wanted.def && index == wanted.index
        )
    }

    /// True if a constraint in the bound `ty` names `wanted`.
    fn constraint_names(&self, ty: TyId, wanted: ImplParam) -> bool {
        match self.table.kind(ty) {
            TyKind::Constrained { constraints, .. } => {
                constraints.iter().any(|&(_, t)| self.names(t, wanted))
            }
            kind => children(kind).any(|t| self.constraint_names(t, wanted)),
        }
    }

    /// The supertraits of the trait `trait_ty` names, and theirs, as
    /// written: worked out once per trait, and kept for later stages.
    pub(in crate::types) fn supertraits(&mut self, trait_ty: TyId) -> Arc<[TyId]> {
        if let Some(known) = self.table.supertraits.get(&trait_ty) {
            return known.clone();
        }
        // Once per trait: `out` doubles as the work list, read from `next`.
        let mut out: Vec<TyId> = Vec::new();
        let mut found = Vec::new();
        let mut next = 0;
        let mut t = trait_ty;
        loop {
            let base = match self.table.kind(t) {
                TyKind::Constrained { base, .. } => *base,
                _ => t,
            };
            // `From(T)`'s supertraits are for the `T` asked about.
            let (def, args) = match self.table.kind(base) {
                TyKind::Named(def) => (Some(*def), None),
                TyKind::Apply { def, args } => (Some(*def), Some(args.clone())),
                _ => (None, None),
            };
            if let Some(def) = def {
                let (_, supers) = self.trait_parts(def);
                let subst = args.map(|args| Subst::new(self, def, &args));
                for &s in supers.iter() {
                    let s = match &subst {
                        Some(subst) => self.subst(subst, s),
                        None => s,
                    };
                    found.clear();
                    self.table.bound_traits(s, &mut found);
                    for &s in &found {
                        if !out.contains(&s) {
                            out.push(s);
                        }
                    }
                }
            }
            let Some(&n) = out.get(next) else { break };
            t = n;
            next += 1;
        }
        let list: Arc<[TyId]> = out.into();
        self.table.supertraits.insert(trait_ty, list.clone());
        list
    }

    /// Records the supertraits of every trait a bound or a `dyn` type
    /// names, for the borrow checker.
    pub(in crate::types) fn record_supertraits(&mut self) {
        let mut bounds = Vec::new();
        for sig in self.table.routines.values() {
            bounds.extend(sig.generics.iter().filter_map(|g| match g {
                GenericSig::Type { bound, .. } => *bound,
                GenericSig::Lifetime { .. } => None,
            }));
        }
        let program = self.program;
        for (index, source) in program.files.iter().enumerate() {
            let file = FileId(crate::program::to_index(index));
            let hir = &source.hir;
            for item in hir.item_ids() {
                if let ItemKind::Impl { generics, .. } = hir.item(item).kind {
                    bounds.extend(hir.list(generics).iter().filter_map(|p| match p.kind {
                        GenericParamKind::Type { bound, .. } => {
                            bound.and_then(|b| self.table.of(file, b))
                        }
                        GenericParamKind::Lifetime { .. } => None,
                    }));
                }
            }
        }
        for ty in self.table.ids() {
            if let TyKind::Dyn(traits, _) = self.table.kind(ty) {
                bounds.extend(traits.iter().copied());
            }
        }
        let mut traits = Vec::new();
        for bound in bounds {
            self.constraints(bound);
            self.table.bound_traits(bound, &mut traits);
        }
        for t in traits {
            self.supertraits(t);
        }
    }

    /// What `bound` fixes: the constraints written in it, and those on
    /// the supertraits of the traits it names, their arguments put in.
    pub(in crate::types) fn constraints(&mut self, bound: TyId) -> Arc<[Constraint]> {
        if let Some(known) = self.table.constraints.get(&bound) {
            return known.clone();
        }
        // Once per bound, and kept: `work` also holds what was seen, read
        // from `next`, once each.
        let mut out = Vec::new();
        let mut work = vec![bound];
        let mut next = 0;
        let add = |work: &mut Vec<TyId>, t: TyId| {
            if !work.contains(&t) {
                work.push(t);
            }
        };
        while let Some(&t) = work.get(next) {
            next += 1;
            // A copy of a kind shares its lists.
            match self.table.kind(t).clone() {
                TyKind::Bounds(list) => list.iter().for_each(|&b| add(&mut work, b)),
                TyKind::Constrained { base, constraints } => {
                    out.extend(constraints.iter().map(|&(name, ty)| Constraint {
                        trait_ty: base,
                        name,
                        ty,
                    }));
                    add(&mut work, base);
                }
                TyKind::Named(def) => {
                    for &s in self.trait_parts(def).1.iter() {
                        add(&mut work, s);
                    }
                }
                TyKind::Apply { def, args } => {
                    let subst = Subst::new(self, def, &args);
                    for &s in self.trait_parts(def).1.iter() {
                        let s = self.subst(&subst, s);
                        add(&mut work, s);
                    }
                }
                // Nothing else names a trait: `type`, `?Sized`, or a type
                // already reported.
                _ => {}
            }
        }
        let list: Arc<[Constraint]> = out.into();
        self.table.constraints.insert(bound, list.clone());
        list
    }

    /// The members of the trait `def` defines, a `const` or a trait-building
    /// `fn`, and the traits it requires: read once per trait.
    pub(in crate::types) fn trait_parts(&mut self, def: DefId) -> TraitParts {
        if let Some(known) = self.trait_parts.get(&def) {
            return known.clone();
        }
        let parts = self.read_trait_parts(def);
        self.trait_parts.insert(def, parts.clone());
        parts
    }

    fn read_trait_parts(&mut self, def: DefId) -> TraitParts {
        let hir = &self.program.file(def.file).hir;
        let value = match hir.item(def.item).kind {
            ItemKind::Const { value, .. } => value,
            ItemKind::Routine(r) => r.body.and_then(|b| match hir.expr(b).kind {
                ExprKind::Block { tail, .. } => tail,
                _ => None,
            }),
            _ => None,
        };
        let none = || (Rc::from([]), Rc::from([]));
        let Some(value) = value else {
            return none();
        };
        let ExprKind::Type(ty) = hir.expr(value).kind else {
            return none();
        };
        let TypeKind::Trait { supertraits, items } = hir.ty(ty).kind else {
            return none();
        };
        let members = hir.list(items).into();
        let supers = hir
            .list(supertraits)
            .iter()
            .map(|&t| self.ty(def.file, t))
            .collect();
        (members, supers)
    }
}

/// The head of a self type, if it has one.
pub(in crate::types) fn head(kind: &TyKind) -> Option<Head> {
    match kind {
        TyKind::Named(def) | TyKind::Apply { def, .. } => Some(Head::Def(*def)),
        TyKind::Prim(p) => Some(Head::Prim(*p)),
        TyKind::Slice(_) => Some(Head::Slice),
        TyKind::Array { .. } => Some(Head::Array),
        TyKind::Pointer { kind, .. } => Some(Head::Pointer(*kind)),
        _ => None,
    }
}

/// A substitution for one use of a routine from an `impl` or a trait.
#[derive(Clone, Debug, Default)]
pub(super) struct Inst {
    /// What `Self` is.
    pub self_ty: Option<TyId>,
    /// Each generic parameter of the `impl` or the routine, by its item and
    /// position.
    pub params: HashMap<(DefId, u32), TyId>,
    /// Each parameter of a trait-building `fn`, as `R` in `FromResidual(R)`.
    pub const_params: HashMap<(DefId, u32), TyId>,
    /// The `impl` the member comes from, for `Self::Item`.
    pub impl_index: Option<usize>,
    /// The trait, for a member found through a bound.
    pub trait_def: Option<DefId>,
    /// True for a type the item being checked writes itself, whose lifetime
    /// names mean what they say there.
    pub own: bool,
}

/// A trait-member call in progress, kept on the heap.
pub(super) struct TraitCall {
    self_var: TyId,
    inst: Inst,
    params: Vec<TyId>,
    ret: TyId,
}

/// A method or associated routine found for a type.
#[derive(Clone, Debug)]
pub(super) struct Found {
    /// The routine.
    pub def: DefId,
    /// What to put in its signature.
    pub inst: Inst,
}

impl Checker<'_, '_, '_> {
    /// The type an associated item path starts with: `Point` in
    /// `Point::new`, `i32` in `i32::MAX`, or `Self`. `expr` is the path,
    /// or a literal of it.
    pub(super) fn path_base(&mut self, expr: ExprId) -> Option<(TyId, Symbol)> {
        use cyallo_hir::hir::PathRef;
        let hir = &self.b.program.file(self.file).hir;
        let (ExprKind::Path(PathRef::Written(path))
        | ExprKind::TypedLiteral {
            path: PathRef::Written(path),
            ..
        }) = hir.expr(expr).kind
        else {
            return None;
        };
        let res = self.b.resolution.exprs.get(&(self.file, expr)).copied();
        self.path_base_in(path, res)
    }

    /// The type the written `path` starts with, as [`Self::path_base`]
    /// finds it; `res` is what resolution made of the whole path.
    pub(super) fn path_base_in(
        &mut self,
        path: cyallo_hir::hir::Path,
        res: Option<Res>,
    ) -> Option<(TyId, Symbol)> {
        let hir = &self.b.program.file(self.file).hir;
        let segments = hir.list(path.segments);
        let (last, rest) = segments.split_last()?;
        let SegmentName::Ident(name) = last.name else {
            return None;
        };
        // A named type, at the end of a path of any length (`m::E::A`).
        if let Some(Res::Deferred { base: Some(def) }) = res {
            let base = match self.b.program.file(def.file).hir.item(def.item).kind {
                ItemKind::Const { .. } => self.const_base(def),
                ItemKind::Routine(_) => {
                    let args = self.open_args(def);
                    self.intern(TyKind::Apply { def, args })
                }
                _ => return None,
            };
            return Some((base, name));
        }
        if rest.len() != 1 {
            return None;
        }
        let base = match rest[0].name {
            SegmentName::SelfType => self.self_ty?,
            SegmentName::Ident(sym) => {
                if let Some(&p) = self.b.primitives.get(&sym) {
                    self.prim(p)
                } else {
                    // A generic parameter of the routine being checked, or
                    // of the `impl` it is in, as `U` in `impl[T, U:
                    // From(T)] Into(U) for T`. An `impl`'s `const` written
                    // as `I::Item` names a type, which trait lookup reads.
                    let hir = &self.b.program.file(self.def.file).hir;
                    if !matches!(hir.item(self.def.item).kind, ItemKind::Routine(_)) {
                        return None;
                    }
                    let (def, index) = [Some(self.def), self.enclosing_impl()]
                        .into_iter()
                        .flatten()
                        .find_map(|def| Some((def, self.type_generic_named(def, sym)?)))?;
                    self.intern(TyKind::Param {
                        def,
                        index: crate::program::to_index(index),
                    })
                }
            }
            _ => return None,
        };
        Some((base, name))
    }

    /// The type a path through the `const` item `def` starts with: what an
    /// alias names, so `Digit::from(..)` for `const Digit = u8 in 0..=9;`
    /// asks the range's `impl`s.
    pub(super) fn const_base(&mut self, def: DefId) -> TyId {
        match self.b.const_class(def) {
            crate::types::ConstClass::Alias(ty) => ty,
            crate::types::ConstClass::Computed => self.intern(TyKind::Const(def)),
            // A value has no members, which looking one up reports.
            crate::types::ConstClass::Nominal(_) | crate::types::ConstClass::Value => {
                self.intern(TyKind::Named(def))
            }
        }
    }

    /// The position of the type parameter `name` among the generic
    /// parameters of the routine or `impl` `def`.
    fn type_generic_named(&self, def: DefId, name: Symbol) -> Option<usize> {
        let hir = &self.b.program.file(def.file).hir;
        hir.list(crate::types::generics_of(hir, def.item))
            .iter()
            .position(|g| {
                matches!(g.kind, cyallo_hir::hir::GenericParamKind::Type { name: n, .. } if n.name == name)
            })
    }

    /// The `impl` the routine being checked is a member of, if it is one.
    fn enclosing_impl(&self) -> Option<DefId> {
        let file = self.def.file;
        let hir = &self.b.program.file(file).hir;
        hir.item_ids().find_map(|item| match hir.item(item).kind {
            ItemKind::Impl { items, .. } if hir.list(items).contains(&self.def.item) => {
                Some(DefId { file, item })
            }
            _ => None,
        })
    }

    /// For a callee that is a trait member, named by a lang item (as the
    /// desugared `for` and `?` name them) or by a path such as
    /// `Iterator::next`: the trait and the member.
    pub(super) fn trait_member_callee(&mut self, callee: ExprId) -> Option<(DefId, DefId)> {
        let hir = &self.b.program.file(self.file).hir;
        match hir.expr(callee).kind {
            ExprKind::Path(cyallo_hir::hir::PathRef::Lang(item)) => self.lang_member(item),
            ExprKind::Path(cyallo_hir::hir::PathRef::Written(path)) => {
                let segments = hir.list(path.segments);
                let SegmentName::Ident(name) = segments.last()?.name else {
                    return None;
                };
                let Some(&Res::Deferred { base: Some(def) }) =
                    self.b.resolution.exprs.get(&(self.file, callee))
                else {
                    return None;
                };
                let is_trait = match self.b.program.file(def.file).hir.item(def.item).kind {
                    ItemKind::Const { .. } => {
                        self.b.const_class(def)
                            == crate::types::ConstClass::Nominal(crate::types::NominalKind::Trait)
                    }
                    _ => false,
                };
                if !is_trait {
                    return None;
                }
                let member = self.trait_member(def, name)?;
                Some((def, member))
            }
            _ => None,
        }
    }

    /// The trait member a lang item names, as `Iterator::next`.
    pub(super) fn lang_member(&self, item: cyallo_hir::LangItem) -> Option<(DefId, DefId)> {
        match self.cx.lang.get(item)? {
            crate::lang::LangTarget::Member { def, member } => Some((
                def,
                DefId {
                    file: def.file,
                    item: member,
                },
            )),
            _ => None,
        }
    }

    /// The trait an operator goes through, by its lang item.
    pub(super) fn operator_trait(&self, decl: LangDecl) -> Option<DefId> {
        self.cx.lang.decl(decl)
    }

    /// The `Output` an operator trait's `impl` gives for `left op right`,
    /// or `None` if `left`'s type has no such `impl`.
    pub(super) fn operator_output(
        &mut self,
        lang_trait: LangDecl,
        left: TyId,
        right: Option<TyId>,
    ) -> Result<Option<TyId>, Vec<usize>> {
        self.proc_operator = false;
        let (Some(trait_def), Some(output)) = (
            self.operator_trait(lang_trait),
            self.intern_symbol("Output"),
        ) else {
            return Ok(None);
        };
        let left = self.shallow(left);
        // A generic parameter: through its bounds.
        if let TyKind::Param { def, index } = self.kind(left) {
            if let Some(b) = self.bounds_of(def, index)
                && self.trait_includes(b, trait_def)
            {
                return Ok(Some(match self.project(left, output, Some(trait_def)) {
                    Some(t) => t,
                    None => self.fresh(VarKind::Any),
                }));
            }
            return Ok(None);
        }
        let mut asked = Inst::default();
        let is_fn_trait = matches!(
            self.b
                .program
                .file(trait_def.file)
                .hir
                .item(trait_def.item)
                .kind,
            ItemKind::Routine(_)
        );
        if is_fn_trait {
            let rhs = right.unwrap_or_else(|| self.fresh(VarKind::Any));
            asked.const_params.insert((trait_def, 0), rhs);
        }
        let (index, inst) = match self.impl_for(left, trait_def, &asked) {
            ImplFor::One(index, inst) => (index, inst),
            ImplFor::Several(indices) => return Err(indices),
            ImplFor::None => return Ok(None),
        };
        // An operator `impl` may be a `proc` (Q35.4); the use reports it
        // in a pure context.
        self.proc_operator = self.impl_has_proc(index);
        match self.impl_const(index, output, &inst) {
            Some(t) => Ok(Some(t)),
            // `PartialEq` and the assignment traits have no `Output`.
            None => Ok(Some(self.unit())),
        }
    }

    /// True if the `impl` at `index` has a member that is a `proc`.
    pub(super) fn impl_has_proc(&self, index: usize) -> bool {
        let entry = &self.b.impls.all[index];
        entry.members.iter().any(|&item| {
            self.b
                .table
                .routines
                .get(&DefId {
                    file: entry.def.file,
                    item,
                })
                .is_some_and(|s| s.kind != crate::types::RoutineKind::Fn)
        })
    }

    /// True if the `impl` of `trait_def` for `ty` has a `proc` member.
    /// Nothing stays bound.
    pub(super) fn operator_is_proc(&mut self, ty: TyId, trait_def: DefId) -> bool {
        let mut found = false;
        self.probe(|c| {
            found = match c.impl_for(ty, trait_def, &Inst::default()) {
                ImplFor::One(index, _) => c.impl_has_proc(index),
                ImplFor::Several(indices) => indices.iter().any(|&i| c.impl_has_proc(i)),
                ImplFor::None => false,
            };
            false
        });
        found
    }

    /// Checks that each member of a trait `impl` keeps the trait's `fn` or
    /// `proc`. A `fn` may implement a `proc` member, since a `fn` stands
    /// wherever a `proc` can (Q17.4); an operator's method may be a `proc`
    /// only on data that isn't plain (Q35.4).
    pub(super) fn check_member_kinds(&mut self, index: usize) {
        let entry = self.b.impls.all[index].clone();
        let Some(trait_def) = entry.trait_def else {
            return;
        };
        let operator = self
            .cx
            .lang
            .decls
            .iter()
            .any(|(decl, &d)| d == trait_def && OPERATOR_TRAITS.contains(decl));
        for &item in &entry.members {
            let def = DefId {
                file: entry.def.file,
                item,
            };
            let ItemKind::Routine(r) = self.b.program.file(def.file).hir.item(item).kind else {
                continue;
            };
            let Some(mine) = self.b.table.routines.get(&def).map(|s| s.kind) else {
                continue;
            };
            let Some(declared) = self.trait_member(trait_def, r.name.name) else {
                continue;
            };
            let Some(theirs) = self.b.table.routines.get(&declared).map(|s| s.kind) else {
                continue;
            };
            if mine == theirs || mine == crate::types::RoutineKind::Fn {
                continue;
            }
            // A `&mut self` member may be a `proc` too: a call through a
            // generic parameter gives `&mut` to data that isn't plain, so it
            // is impure already (Q29, Q36.8).
            if theirs == crate::types::RoutineKind::Fn
                && (operator || self.takes_mut_self(declared))
            {
                if self.has_marker(entry.self_ty, super::Marker::Plain) {
                    let shown = entry.self_ty;
                    self.b
                        .errors
                        .push(crate::error::AirError::ProcMemberOnPlain {
                            file: def.file,
                            span: r.name.span,
                            ty: shown,
                            operator,
                        });
                }
                continue;
            }
            self.b.errors.push(crate::error::AirError::MemberKind {
                file: def.file,
                span: r.name.span,
                name: r.name.name,
                declared: match theirs {
                    crate::types::RoutineKind::Fn => "fn",
                    _ => "proc",
                },
            });
        }
    }

    /// True if the routine `def` takes `&mut self` first.
    fn takes_mut_self(&mut self, def: DefId) -> bool {
        let Some(first) = self
            .b
            .table
            .routines
            .get(&def)
            .and_then(|s| s.params.first().cloned())
        else {
            return false;
        };
        match first {
            crate::types::ParamSig::SelfShort(mode) => mode == cyallo_hir::hir::SelfMode::RefMut,
            crate::types::ParamSig::SelfTyped(ty) => {
                matches!(self.kind(ty), TyKind::Ref { mutable: true, .. })
            }
            _ => false,
        }
    }

    fn intern_symbol(&self, text: &str) -> Option<Symbol> {
        self.b.program.intern(text)
    }
}

impl Checker<'_, '_, '_> {
    /// The bound the trait `def` declares for its associated `const`
    /// `name`, as `Display` in `const Item: Display;`.
    pub(super) fn declared_bound(&mut self, def: DefId, name: Symbol) -> Option<TyId> {
        let (members, _) = self.b.trait_parts(def);
        let hir = &self.b.program.file(def.file).hir;
        let ty = members.iter().find_map(|&m| match hir.item(m).kind {
            ItemKind::Const { name: n, ty, .. } if n.name == name => ty,
            _ => None,
        })?;
        Some(self.b.ty(def.file, ty))
    }

    /// Checks that the trait `impl` at `index` gives what its trait asks:
    /// every member with no default and no other, its supertraits, and the
    /// bound of each associated `const`.
    pub(super) fn check_obligations(&mut self, index: usize) {
        let entry = self.b.impls.all[index].clone();
        let (Some(trait_def), Some(trait_ty)) = (entry.trait_def, entry.trait_ty) else {
            return;
        };
        // A marker's `impl` is checked by the marker's own rule.
        if self.marker_of(trait_def).is_some() {
            return;
        }
        let file = entry.def.file;
        let program = self.b.program;
        let hir = &program.file(file).hir;
        let span = match hir.item(entry.def.item).kind {
            ItemKind::Impl { self_ty, .. } => hir.ty(self_ty).span,
            _ => return,
        };
        let inst = Inst {
            self_ty: Some(entry.self_ty),
            impl_index: Some(index),
            trait_def: Some(trait_def),
            ..Inst::default()
        };
        for supertrait in self.b.supertraits(trait_ty).iter().copied() {
            let wanted = self.inst(supertrait, &inst);
            self.require_impl(entry.self_ty, wanted, span);
        }
        let (declared, _) = self.b.trait_parts(trait_def);
        let trait_hir = &program.file(trait_def.file).hir;
        // A signature can name an associated `const` that is missing.
        let mut lacks_const = false;
        for &member in declared.iter() {
            let (name, required) = match trait_hir.item(member).kind {
                ItemKind::Routine(r) => (r.name.name, r.body.is_none()),
                ItemKind::Const { name, value, .. } => (name.name, value.is_none()),
                _ => continue,
            };
            if required
                && !entry
                    .members
                    .iter()
                    .any(|&m| item_name(hir, m) == Some(name))
            {
                lacks_const |= matches!(trait_hir.item(member).kind, ItemKind::Const { .. });
                self.b
                    .errors
                    .push(AirError::MissingMember { file, span, name });
            }
        }
        for &member in &entry.members {
            let Some(name) = item_name(hir, member) else {
                continue;
            };
            if !declared
                .iter()
                .any(|&m| item_name(trait_hir, m) == Some(name))
            {
                self.b.errors.push(AirError::NotAMember {
                    file,
                    span: hir.item(member).span,
                    name,
                    trait_ty,
                });
                continue;
            }
            if let ItemKind::Routine(_) = hir.item(member).kind {
                let mine = DefId { file, item: member };
                if let Some(theirs) = self.trait_member(trait_def, name)
                    && !lacks_const
                    && !self.signature_matches(mine, theirs, trait_ty, &inst)
                {
                    self.b.errors.push(AirError::MemberSignature {
                        file,
                        span: hir.item(member).span,
                        name,
                        trait_ty,
                    });
                }
                continue;
            }
            let Some(bound) = self.declared_bound(trait_def, name) else {
                continue;
            };
            let Some(given) = self.impl_const(index, name, &inst) else {
                continue;
            };
            let bound = self.inst(bound, &inst);
            for wanted in self.bound_traits(bound).iter().copied() {
                self.require_impl(given, wanted, hir.item(member).span);
            }
        }
    }

    /// True if the `impl`'s `mine` takes and gives what the trait's
    /// `theirs` says, once `inst` puts the `impl` in. Lifetimes are the
    /// borrow checker's.
    fn signature_matches(
        &mut self,
        mine: DefId,
        theirs: DefId,
        trait_ty: TyId,
        inst: &Inst,
    ) -> bool {
        let routines = &self.b.table.routines;
        let (Some(mine_sig), Some(their_sig)) = (routines.get(&mine), routines.get(&theirs)) else {
            return true;
        };
        let (mine_sig, their_sig) = (mine_sig.clone(), their_sig.clone());
        let Some(self_ty) = inst.self_ty else {
            return true;
        };
        let mut inst = inst.clone();
        if let Some(trait_def) = inst.trait_def {
            self.bind_trait_args(trait_ty, trait_def, &mut inst);
        }
        // A generic parameter of theirs is mine at the same position.
        let types = |g: &&GenericSig| matches!(g, GenericSig::Type { .. });
        if mine_sig.generics.iter().filter(types).count()
            != their_sig.generics.iter().filter(types).count()
        {
            return false;
        }
        for (i, g) in their_sig.generics.iter().enumerate() {
            if types(&g) {
                let index = crate::program::to_index(i);
                let param = self.intern(TyKind::Param { def: mine, index });
                inst.params.insert((theirs, index), param);
            }
        }
        let not_lifetime = |p: &&ParamSig| !matches!(p, ParamSig::Lifetime(_));
        let mine_params = mine_sig
            .params
            .iter()
            .enumerate()
            .filter(|(_, p)| not_lifetime(p));
        let their_params = their_sig
            .params
            .iter()
            .enumerate()
            .filter(|(_, p)| not_lifetime(p));
        if mine_params.clone().count() != their_params.clone().count() {
            return false;
        }
        for ((i, _), (j, p)) in mine_params.clone().zip(their_params.clone()) {
            if matches!(p, ParamSig::Const { .. }) {
                let at = crate::program::to_index(i);
                let param = self.intern(TyKind::ConstParam {
                    def: mine,
                    index: at,
                });
                inst.const_params
                    .insert((theirs, crate::program::to_index(j)), param);
            }
        }
        let own = Inst {
            self_ty: Some(self_ty),
            impl_index: inst.impl_index,
            ..Inst::default()
        };
        let mut pairs = Vec::new();
        for ((_, a), (_, b)) in mine_params.zip(their_params) {
            let kinds_agree = matches!(a, ParamSig::Const { .. })
                == matches!(b, ParamSig::Const { .. })
                && matches!(a, ParamSig::Value(_)) == matches!(b, ParamSig::Value(_));
            let (Some(a), Some(b)) = (self.param_type(a, self_ty), self.param_type(b, self_ty))
            else {
                return false;
            };
            if !kinds_agree {
                return false;
            }
            pairs.push((a, b));
        }
        pairs.push((mine_sig.ret, their_sig.ret));
        self.renamed = Some((theirs, mine));
        let matches = pairs.into_iter().all(|(a, b)| {
            let a = self.inst(a, &own);
            let b = self.inst(b, &inst);
            self.probe(|c| c.unify(a, b))
        });
        self.renamed = None;
        matches
    }

    /// The type a parameter takes, a `self` written short being `self_ty`
    /// or a reference to it.
    pub(super) fn param_type(&mut self, param: &ParamSig, self_ty: TyId) -> Option<TyId> {
        match *param {
            ParamSig::Value(ty) | ParamSig::Const { ty, .. } | ParamSig::SelfTyped(ty) => Some(ty),
            ParamSig::SelfShort(mode) => Some(self.receiver_type(mode, self_ty)),
            ParamSig::Lifetime(_) => None,
        }
    }

    /// The type of `self`, written short as `mode`, for the self type
    /// `self_ty`.
    pub(super) fn receiver_type(&mut self, mode: SelfMode, self_ty: TyId) -> TyId {
        match mode {
            SelfMode::Value => self_ty,
            SelfMode::Ref | SelfMode::RefMut => self.intern(TyKind::Ref {
                region: Region::Elided,
                mutable: mode == SelfMode::RefMut,
                inner: self_ty,
            }),
        }
    }

    /// Reports at `span` that `ty` doesn't implement `wanted`.
    fn require_impl(&mut self, ty: TyId, wanted: TyId, span: Span) {
        if self.implementing(ty, wanted, 0).is_some() || self.has_error(ty) {
            return;
        }
        self.b.errors.push(AirError::NotImplemented {
            file: self.file,
            span,
            ty,
            bound: wanted,
        });
    }
}

/// The name `item` declares.
fn item_name(hir: &Hir, item: ItemId) -> Option<Symbol> {
    match hir.item(item).kind {
        ItemKind::Routine(r) => Some(r.name.name),
        ItemKind::Const { name, .. } => Some(name.name),
        _ => None,
    }
}
