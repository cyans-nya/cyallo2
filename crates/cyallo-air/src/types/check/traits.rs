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

mod implements;
mod instantiate;
mod members;

use cyallo_hir::hir::{
    ExprKind, GenericParam, GenericParamKind, ItemKind, List, SegmentName, TypeKind,
};
use cyallo_hir::{ExprId, ItemId, TypeId};
use cyallo_lexer::Symbol;
use rustc_hash::FxHashMap as HashMap;
use std::rc::Rc;

use super::{AirError, Checker, VarKind};
use crate::prim::{Prim, PrimClass};
use crate::program::FileId;
use crate::res::{DefId, Local, Res};
use crate::types::eval::children;
use crate::types::{Builder, ParamSig, TyArg, TyId, TyKind, Written};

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
const OPERATOR_TRAITS: [&str; 30] = [
    "Add",
    "Sub",
    "Mul",
    "Div",
    "Rem",
    "BitAnd",
    "BitOr",
    "BitXor",
    "Shl",
    "Shr",
    "Neg",
    "Not",
    "AddAssign",
    "SubAssign",
    "MulAssign",
    "DivAssign",
    "RemAssign",
    "BitAndAssign",
    "BitOrAssign",
    "BitXorAssign",
    "ShlAssign",
    "ShrAssign",
    "Index",
    "IndexMut",
    "PartialEq",
    "Eq",
    "PartialOrd",
    "Ord",
    "Deref",
    "DerefMut",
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
    /// The `impl` of `trait_def` for `ty`, if one matches, with what its
    /// generic parameters are; its trait is unified with the one asked for.
    pub(super) fn impl_for(
        &mut self,
        ty: TyId,
        trait_def: DefId,
        asked: &Inst,
    ) -> Option<(usize, Inst)> {
        if matches!(
            self.kind(ty),
            TyKind::Var(_) | TyKind::Unknown | TyKind::Error
        ) {
            return None;
        }
        let want = self.trait_as_asked(trait_def, asked);
        for index in self.candidates(ty).iter() {
            let entry = self.b.impls.all[index].clone();
            if entry.trait_def != Some(trait_def) {
                continue;
            }
            let mut inst = Inst {
                impl_index: Some(index),
                ..Inst::default()
            };
            let ok = self.probe(|c| c.match_impl(&entry, ty, want, &mut inst, 0));
            if ok {
                inst.self_ty = Some(ty);
                return Some((index, inst));
            }
        }
        None
    }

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
                ItemKind::Const { .. } => self.intern(TyKind::Named(def)),
                ItemKind::Routine(r) => {
                    let n = self.b.program.file(def.file).hir.list(r.params).len();
                    let args = (0..n)
                        .map(|_| TyArg::Ty(self.fresh(VarKind::Any)))
                        .collect();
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

    /// The trait an operator goes through, by its lang name.
    pub(super) fn operator_trait(&self, name: &str) -> Option<DefId> {
        self.cx.lang.decls.get(name).copied()
    }

    /// The `Output` an operator trait's `impl` gives for `left op right`,
    /// or `None` if `left`'s type has no such `impl`.
    pub(super) fn operator_output(
        &mut self,
        trait_name: &str,
        left: TyId,
        right: Option<TyId>,
    ) -> Option<TyId> {
        self.proc_operator = false;
        let trait_def = self.operator_trait(trait_name)?;
        let left = self.shallow(left);
        let output = self.intern_symbol("Output")?;
        // A generic parameter: through its bounds.
        if let TyKind::Param { def, index } = self.kind(left) {
            if let Some(b) = self.bounds_of(def, index)
                && self.trait_includes(b, trait_def)
            {
                return Some(match self.project(left, output, Some(trait_def)) {
                    Some(t) => t,
                    None => self.fresh(VarKind::Any),
                });
            }
            return None;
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
        let (index, inst) = self.impl_for(left, trait_def, &asked)?;
        // An operator `impl` may be a `proc` (Q35.4); the use reports it
        // in a pure context.
        self.proc_operator = self.impl_has_proc(index);
        match self.impl_const(index, output, &inst) {
            Some(t) => Some(t),
            // `PartialEq` and the assignment traits have no `Output`.
            None => Some(self.unit()),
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
            found = c
                .impl_for(ty, trait_def, &Inst::default())
                .is_some_and(|(index, _)| c.impl_has_proc(index));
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
            .any(|(name, &d)| d == trait_def && OPERATOR_TRAITS.contains(name));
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
