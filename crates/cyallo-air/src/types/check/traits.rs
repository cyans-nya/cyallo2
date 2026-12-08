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
//! Not yet: whether a trait is in scope where its method is called (every
//! `impl` is considered), and choosing between two traits that give one
//! name (the first found is used).

use cyallo_hir::hir::{ExprKind, ItemKind, SegmentName, TypeKind};
use cyallo_hir::{ExprId, ItemId, TypeId};
use cyallo_lexer::Symbol;
use rustc_hash::FxHashMap as HashMap;

use super::{Checker, VarKind};
use crate::prim::{Prim, PrimClass};
use crate::program::FileId;
use crate::res::{DefId, Res};
use crate::types::{Builder, ParamSig, TyArg, TyId, TyKind};

/// How deeply bounds are checked inside bounds.
const MAX_BOUND_DEPTH: u32 = 4;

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

/// Every `impl`, indexed by the head of its self type.
#[derive(Debug, Default)]
pub(in crate::types) struct Impls {
    pub all: Vec<std::rc::Rc<ImplEntry>>,
    pub by_head: HashMap<Head, Vec<usize>>,
    /// `impl`s whose self type is a generic parameter, as a blanket `impl`.
    pub blanket: Vec<usize>,
}

impl Builder<'_> {
    /// Collects every `impl` in the program.
    pub(in crate::types) fn collect_impls(&mut self) {
        let mut impls = Impls::default();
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
                let _ = generics;
                let at = impls.all.len();
                match head(self.table.kind(self_ty)) {
                    Some(h) => impls.by_head.entry(h).or_default().push(at),
                    None => impls.blanket.push(at),
                }
                impls.all.push(std::rc::Rc::new(entry));
            }
        }
        self.impls = impls;
    }

    /// The members of the trait `def` defines, a `const` or a trait-building
    /// `fn`, and the traits it requires.
    pub(in crate::types) fn trait_parts(&mut self, def: DefId) -> (Vec<ItemId>, Vec<TyId>) {
        let hir = &self.program.file(def.file).hir;
        let value = match hir.item(def.item).kind {
            ItemKind::Const { value, .. } => value,
            ItemKind::Routine(r) => r.body.and_then(|b| match hir.expr(b).kind {
                ExprKind::Block { tail, .. } => tail,
                _ => None,
            }),
            _ => None,
        };
        let Some(value) = value else {
            return (Vec::new(), Vec::new());
        };
        let ExprKind::Type(ty) = hir.expr(value).kind else {
            return (Vec::new(), Vec::new());
        };
        let TypeKind::Trait { supertraits, items } = hir.ty(ty).kind else {
            return (Vec::new(), Vec::new());
        };
        // The members are kept in the trait table, which outlives this call.
        let members = hir.list(items).to_vec();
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
    /// Runs `f`, undoing every variable it bound if it gives false.
    pub(super) fn probe(&mut self, f: impl FnOnce(&mut Self) -> bool) -> bool {
        let len = self.vars.len();
        let mark = self.trail.len();
        self.probing += 1;
        let ok = f(self);
        self.probing -= 1;
        if !ok {
            // A variable is bound only once, so unbinding undoes it.
            for slot in self.trail.drain(mark..) {
                if slot < len {
                    self.vars[slot].bound = None;
                }
            }
            self.vars.truncate(len);
        } else if self.probing == 0 {
            self.trail.clear();
        }
        ok
    }

    /// Fresh variables for the generic parameters of `def` (an `impl` or a
    /// routine), added to `inst`.
    fn fresh_generics(&mut self, def: DefId, inst: &mut Inst) {
        let count = match self.b.program.file(def.file).hir.item(def.item).kind {
            ItemKind::Impl { generics, .. } => {
                self.b.program.file(def.file).hir.list(generics).len()
            }
            ItemKind::Routine(r) => self.b.program.file(def.file).hir.list(r.generics).len(),
            _ => 0,
        };
        for i in 0..count {
            let var = self.fresh(VarKind::Any);
            inst.params.insert((def, crate::program::to_index(i)), var);
        }
    }

    /// `ty` with `inst` put in: `Self`, generic parameters, a trait-building
    /// `fn`'s parameters, and `Self::Item` and the like.
    pub(super) fn inst(&mut self, ty: TyId, inst: &Inst) -> TyId {
        self.inst_depth(ty, inst, 0)
    }

    fn inst_depth(&mut self, ty: TyId, inst: &Inst, depth: u32) -> TyId {
        if depth > crate::types::MAX_NESTING {
            return ty;
        }
        match self.kind(ty) {
            TyKind::SelfTy => return inst.self_ty.unwrap_or(ty),
            TyKind::Param { def, index } => {
                if let Some(&t) = inst.params.get(&(def, index)) {
                    return t;
                }
            }
            TyKind::ConstParam { def, index } => {
                if let Some(&t) = inst.const_params.get(&(def, index)) {
                    return t;
                }
            }
            TyKind::Deferred(file, written) => {
                return match self.projection(file, written, inst) {
                    Some(t) => t,
                    None => self.fresh(VarKind::Any),
                };
            }
            // A lifetime of the `impl` or routine means nothing at the use;
            // regions are not checked yet.
            TyKind::Ref {
                region: crate::types::Region::Named(_),
                mutable,
                inner,
            } => {
                let inner = self.inst_depth(inner, inst, depth + 1);
                return self.intern(TyKind::Ref {
                    region: crate::types::Region::Elided,
                    mutable,
                    inner,
                });
            }
            _ => {}
        }
        self.map(ty, &mut |c, t| Some(c.inst_depth(t, inst, depth + 1)))
    }

    /// `Self::Item` or `I::Item`, written at `ty` in `file`: the associated
    /// `const` of the type the path starts with.
    fn projection(&mut self, file: FileId, ty: TypeId, inst: &Inst) -> Option<TyId> {
        let hir = &self.b.program.file(file).hir;
        let TypeKind::Path { path, .. } = hir.ty(ty).kind else {
            return None;
        };
        let segments = hir.list(path.segments);
        let [first, .., last] = segments else {
            return None;
        };
        let SegmentName::Ident(name) = last.name else {
            return None;
        };
        let base = match first.name {
            SegmentName::SelfType => inst.self_ty?,
            SegmentName::Ident(param) => {
                // A generic parameter of the `impl` or routine, by name.
                let found = inst
                    .params
                    .iter()
                    .find(|((def, index), _)| self.generic_name(*def, *index) == Some(param))
                    .map(|(_, &t)| t);
                found?
            }
            _ => return None,
        };
        // `Self::Item` inside an `impl`: its own `const`.
        if matches!(first.name, SegmentName::SelfType)
            && let Some(index) = inst.impl_index
            && let Some(t) = self.impl_const(index, name, inst)
        {
            return Some(t);
        }
        self.project(base, name, inst.trait_def)
    }

    fn generic_name(&self, def: DefId, index: u32) -> Option<Symbol> {
        let hir = &self.b.program.file(def.file).hir;
        let generics = match hir.item(def.item).kind {
            ItemKind::Impl { generics, .. } => generics,
            ItemKind::Routine(r) => r.generics,
            _ => return None,
        };
        match hir.list(generics).get(index as usize)?.kind {
            cyallo_hir::hir::GenericParamKind::Type { name, .. } => Some(name.name),
            cyallo_hir::hir::GenericParamKind::Lifetime { .. } => None,
        }
    }

    /// The associated `const` `name` of `base`'s type: from an `impl` for
    /// it that has one, or from a bound such as `Iterator[Item = T]`.
    pub(super) fn project(
        &mut self,
        base: TyId,
        name: Symbol,
        trait_def: Option<DefId>,
    ) -> Option<TyId> {
        // `Item = I::Item` in a blanket `impl` would look for itself.
        if self.projecting >= MAX_BOUND_DEPTH {
            return None;
        }
        self.projecting += 1;
        let found = self.project_inner(base, name, trait_def);
        self.projecting -= 1;
        found
    }

    fn project_inner(
        &mut self,
        base: TyId,
        name: Symbol,
        trait_def: Option<DefId>,
    ) -> Option<TyId> {
        let base = self.shallow(base);
        // A type not known yet would match any `impl`, a blanket one first,
        // and fix the answer too early: `IntoIterator::into_iter(x)`'s
        // `Self::IntoIter` before `x`'s type is in.
        if matches!(self.kind(base), TyKind::Var(_)) {
            return None;
        }
        if let TyKind::Param { def, index } = self.kind(base) {
            for bound in self.bounds_of(def, index) {
                if let TyKind::Constrained { constraints, .. } = self.kind(bound)
                    && let Some(&(_, t)) = constraints.iter().find(|(n, _)| *n == name)
                {
                    return Some(t);
                }
            }
            return None;
        }
        for index in self.candidates(base) {
            let entry = self.b.impls.all[index].clone();
            if trait_def.is_some_and(|t| entry.trait_def != Some(t)) {
                continue;
            }
            if !self.has_const(&entry, name) {
                continue;
            }
            let mut inst = Inst {
                impl_index: Some(index),
                ..Inst::default()
            };
            let matched = self.probe(|c| c.match_impl(&entry, base, &mut inst, 0));
            if matched {
                inst.self_ty = Some(base);
                return self.impl_const(index, name, &inst);
            }
        }
        None
    }

    fn has_const(&self, entry: &ImplEntry, name: Symbol) -> bool {
        let hir = &self.b.program.file(entry.def.file).hir;
        entry
            .members
            .iter()
            .any(|&m| matches!(hir.item(m).kind, ItemKind::Const { name: n, .. } if n.name == name))
    }

    /// The value of the associated `const` `name` in the `impl` at
    /// `index`, with `inst` put in.
    fn impl_const(&mut self, index: usize, name: Symbol, inst: &Inst) -> Option<TyId> {
        let entry = self.b.impls.all[index].clone();
        let file = entry.def.file;
        let value = entry.members.iter().find_map(|&m| {
            match self.b.program.file(file).hir.item(m).kind {
                ItemKind::Const {
                    name: n,
                    value: Some(v),
                    ..
                } if n.name == name => Some(v),
                _ => None,
            }
        })?;
        let mut inst = inst.clone();
        inst.impl_index = Some(index);
        match self.b.expr_type(file, value) {
            Some(ty) => Some(self.inst(ty, &inst)),
            None => self.path_projection(file, value, &inst),
        }
    }

    /// A value such as `I::Item`, written as an expression.
    fn path_projection(&mut self, file: FileId, value: ExprId, inst: &Inst) -> Option<TyId> {
        let hir = &self.b.program.file(file).hir;
        let ExprKind::Path(cyallo_hir::hir::PathRef::Written(path)) = hir.expr(value).kind else {
            return None;
        };
        let segments = hir.list(path.segments);
        let [first, .., last] = segments else {
            return None;
        };
        let (SegmentName::Ident(param), SegmentName::Ident(name)) = (first.name, last.name) else {
            return None;
        };
        let base = inst
            .params
            .iter()
            .find(|((def, index), _)| self.generic_name(*def, *index) == Some(param))
            .map(|(_, &t)| t)?;
        self.project(base, name, None)
    }

    /// The `impl`s that might be for `ty`: those with its head, then the
    /// blanket ones.
    fn candidates(&mut self, ty: TyId) -> Vec<usize> {
        let kind = self.kind(ty);
        let mut out = match head(&kind) {
            Some(h) => self.b.impls.by_head.get(&h).cloned().unwrap_or_default(),
            None => Vec::new(),
        };
        out.extend(self.b.impls.blanket.iter().copied());
        out
    }

    /// Unifies `entry`'s self type with `ty`, with fresh variables for its
    /// generic parameters in `inst`, and checks their bounds.
    fn match_impl(&mut self, entry: &ImplEntry, ty: TyId, inst: &mut Inst, depth: u32) -> bool {
        self.fresh_generics(entry.def, inst);
        let self_ty = self.inst(entry.self_ty, inst);
        if !self.unify(self_ty, ty) {
            return false;
        }
        self.bounds_hold(entry.def, inst, depth)
    }

    /// The `impl`s that met the bounds of the generic parameters of the
    /// `impl` `def`, matched with `inst`.
    pub(super) fn chosen_for(
        &mut self,
        def: DefId,
        inst: &Inst,
        depth: u32,
    ) -> Vec<super::super::Chosen> {
        let mut out = Vec::new();
        if depth >= MAX_BOUND_DEPTH {
            return out;
        }
        let hir = &self.b.program.file(def.file).hir;
        let ItemKind::Impl { generics, .. } = hir.item(def.item).kind else {
            return out;
        };
        let params = hir.list(generics);
        for (i, p) in params.iter().enumerate() {
            let cyallo_hir::hir::GenericParamKind::Type {
                bound: Some(bound), ..
            } = p.kind
            else {
                continue;
            };
            let index = crate::program::to_index(i);
            let Some(&var) = inst.params.get(&(def, index)) else {
                continue;
            };
            let bound = self.b.ty(def.file, bound);
            let mut wanted = self.bound_traits(bound);
            for t in wanted.clone() {
                wanted.extend(self.supertraits(t));
            }
            for trait_ty in wanted {
                if let Some(Some((impl_def, nested))) = self.implementing(var, trait_ty, depth + 1)
                {
                    out.push(super::super::Chosen {
                        of: super::super::ChosenFor::Param(index),
                        impl_def,
                        nested,
                    });
                }
            }
        }
        out
    }

    /// The supertraits of the trait `trait_ty` names, and theirs, as
    /// written.
    pub(super) fn supertraits(&mut self, trait_ty: TyId) -> Vec<TyId> {
        let mut out: Vec<TyId> = Vec::new();
        let mut work = vec![trait_ty];
        while let Some(t) = work.pop() {
            if out.len() > MAX_BOUND_DEPTH as usize {
                break;
            }
            let Some(def) = self.trait_def_of(t) else {
                continue;
            };
            let (_, supers) = self.b.trait_parts(def);
            for s in supers {
                for s in self.bound_traits(s) {
                    if !out.contains(&s) {
                        out.push(s);
                        work.push(s);
                    }
                }
            }
        }
        out
    }

    /// True if every generic parameter of `def` meets its trait bounds.
    fn bounds_hold(&mut self, def: DefId, inst: &Inst, depth: u32) -> bool {
        if depth >= MAX_BOUND_DEPTH {
            return true;
        }
        let hir = &self.b.program.file(def.file).hir;
        let generics = match hir.item(def.item).kind {
            ItemKind::Impl { generics, .. } => generics,
            _ => return true,
        };
        let params = hir.list(generics);
        for (i, p) in params.iter().enumerate() {
            let cyallo_hir::hir::GenericParamKind::Type {
                bound: Some(bound), ..
            } = p.kind
            else {
                continue;
            };
            let Some(&var) = inst.params.get(&(def, crate::program::to_index(i))) else {
                continue;
            };
            let bound = self.b.ty(def.file, bound);
            for trait_ty in self.bound_traits(bound) {
                let t = self.shallow(var);
                // A variable not yet known meets any bound for now.
                if matches!(self.kind(t), TyKind::Var(_)) {
                    continue;
                }
                if !self.implements(t, trait_ty, depth + 1) {
                    return false;
                }
            }
        }
        true
    }

    /// The traits a bound names: `A + B`, or one, with any constraints
    /// dropped.
    pub(super) fn bound_traits(&mut self, bound: TyId) -> Vec<TyId> {
        match self.kind(bound) {
            TyKind::Bounds(list) => list
                .iter()
                .cloned()
                .flat_map(|b| self.bound_traits(b))
                .collect(),
            TyKind::Constrained { base, .. } => vec![base],
            // `?Sized` lifts a requirement; it adds none.
            TyKind::Prim(Prim::Type) | TyKind::Maybe(_) => Vec::new(),
            _ => vec![bound],
        }
    }

    /// The trait's item a trait type names.
    pub(super) fn trait_def_of(&mut self, trait_ty: TyId) -> Option<DefId> {
        match self.kind(trait_ty) {
            TyKind::Named(d) | TyKind::Apply { def: d, .. } => Some(d),
            TyKind::Constrained { base, .. } => self.trait_def_of(base),
            _ => None,
        }
    }

    /// True if `ty` implements the trait `trait_ty`: by an `impl`, by a
    /// bound of a generic parameter, or by the built-in rules for primitive
    /// types.
    pub(super) fn implements(&mut self, ty: TyId, trait_ty: TyId, depth: u32) -> bool {
        self.implementing(ty, trait_ty, depth).is_some()
    }

    /// How `ty` implements the trait `trait_ty`: `Some(Some(impl))` by an
    /// `impl` item, with the `impl`s that met its own bounds, `Some(None)`
    /// otherwise (a bound, a built-in rule, a type not known), and `None`
    /// if it doesn't.
    pub(super) fn implementing(
        &mut self,
        ty: TyId,
        trait_ty: TyId,
        depth: u32,
    ) -> Option<Option<(DefId, Vec<super::super::Chosen>)>> {
        let Some(trait_def) = self.trait_def_of(trait_ty) else {
            return Some(None);
        };
        if let Some(m) = self.marker_of(trait_def) {
            return self.has_marker(ty, m).then_some(None);
        }
        let ty = self.shallow(ty);
        match self.kind(ty) {
            // A primitive has the built-in rules, and the `impl`s written
            // for it, as `impl Num for f64`.
            TyKind::Prim(p) if self.builtin(trait_def, p) => return Some(None),
            TyKind::Param { def, index } => {
                return self
                    .bounds_of(def, index)
                    .into_iter()
                    .any(|b| self.trait_includes(b, trait_def, 0))
                    .then_some(None);
            }
            TyKind::Var(_) | TyKind::Unknown | TyKind::Error => return Some(None),
            _ => {}
        }
        for index in self.candidates(ty) {
            let entry = self.b.impls.all[index].clone();
            if entry.trait_def != Some(trait_def) {
                continue;
            }
            let mut inst = Inst::default();
            let found = self.probe(|c| {
                if !c.match_impl(&entry, ty, &mut inst, depth) {
                    return false;
                }
                match entry.trait_ty {
                    Some(written) => {
                        let mine = c.inst(written, &inst);
                        c.unify(mine, trait_ty)
                    }
                    None => true,
                }
            });
            if found {
                let nested = self.chosen_for(entry.def, &inst, depth);
                return Some(Some((entry.def, nested)));
            }
        }
        None
    }

    /// True if the bound `bound` is the trait `want`, or requires it.
    pub(super) fn trait_includes(&mut self, bound: TyId, want: DefId, depth: u32) -> bool {
        if depth > MAX_BOUND_DEPTH {
            return false;
        }
        for t in self.bound_traits(bound) {
            let Some(def) = self.trait_def_of(t) else {
                continue;
            };
            if def == want {
                return true;
            }
            let (_, supers) = self.b.trait_parts(def);
            if supers
                .into_iter()
                .any(|s| self.trait_includes(s, want, depth + 1))
            {
                return true;
            }
        }
        false
    }

    /// The bounds of the generic parameter `index` of `def`.
    pub(super) fn bounds_of(&mut self, def: DefId, index: u32) -> Vec<TyId> {
        let hir = &self.b.program.file(def.file).hir;
        let generics = match hir.item(def.item).kind {
            ItemKind::Impl { generics, .. } => generics,
            ItemKind::Routine(r) => r.generics,
            _ => return Vec::new(),
        };
        match hir.list(generics).get(index as usize).map(|g| g.kind) {
            Some(cyallo_hir::hir::GenericParamKind::Type {
                bound: Some(bound), ..
            }) => {
                let bound = self.b.ty(def.file, bound);
                vec![bound]
            }
            _ => Vec::new(),
        }
    }

    /// The bound of the type-building routine `def`'s `const` parameter
    /// `index`: `Num` in `const T: Num`.
    pub(super) fn const_bound_of(&mut self, def: DefId, index: u32) -> Option<TyId> {
        let hir = &self.b.program.file(def.file).hir;
        let ItemKind::Routine(r) = hir.item(def.item).kind else {
            return None;
        };
        match hir.list(r.params).get(index as usize).map(|p| p.kind) {
            Some(cyallo_hir::hir::ParamKind::Const { ty, .. }) => Some(self.b.ty(def.file, ty)),
            _ => None,
        }
    }

    /// The traits a primitive type implements by built-in rules (Q23.7).
    fn builtin(&mut self, trait_def: DefId, prim: Prim) -> bool {
        let Some(name) = self
            .cx
            .lang
            .decls
            .iter()
            .find(|(_, d)| **d == trait_def)
            .map(|(n, _)| *n)
        else {
            return false;
        };
        let int = prim.is_int();
        let float = prim.is_float();
        let scalar = matches!(prim.class(), PrimClass::Bool | PrimClass::Char);
        match name {
            "PartialEq" | "PartialOrd" => int || float || scalar,
            "Eq" | "Ord" => int || scalar,
            "Step" => int,
            "Add" | "Sub" | "Mul" | "Div" | "Rem" | "Neg" | "AddAssign" | "SubAssign"
            | "MulAssign" | "DivAssign" | "RemAssign" => int || float,
            "BitAnd" | "BitOr" | "BitXor" | "Not" | "BitAndAssign" | "BitOrAssign"
            | "BitXorAssign" => int || prim == Prim::Bool,
            "Shl" | "Shr" | "ShlAssign" | "ShrAssign" => int,
            _ => false,
        }
    }

    /// The method or associated routine `name` for a value of type `ty`:
    /// its own first, then from traits it implements, then from a generic
    /// parameter's bounds.
    pub(super) fn lookup(&mut self, ty: TyId, name: Symbol) -> Option<Found> {
        let ty = self.shallow(ty);
        match self.kind(ty) {
            TyKind::Param { def, index } => {
                let bounds = self.bounds_of(def, index);
                return self.lookup_in_bounds(&bounds, ty, name);
            }
            TyKind::SelfTy => {
                // Inside a trait's default method: the trait's members.
                let trait_def = self.trait_def?;
                let bound = self.intern(TyKind::Named(trait_def));
                return self.lookup_in_bounds(&[bound], ty, name);
            }
            TyKind::Dyn(bounds) => return self.lookup_in_bounds(&bounds, ty, name),
            TyKind::Var(_) | TyKind::Unknown | TyKind::Error => return None,
            _ => {}
        }
        let candidates = self.candidates(ty);
        // Inherent `impl`s first (Q35.5); then those of traits in scope,
        // where two traits giving the name is ambiguous.
        let scope = self.scope.clone();
        let traits = self.traits_giving(ty, name, &candidates, scope.as_deref());
        if traits.len() > 1 {
            self.ambiguous = traits;
        }
        for pass in [true, false] {
            for &index in &candidates {
                let entry = self.b.impls.all[index].clone();
                if entry.trait_def.is_none() != pass {
                    continue;
                }
                if let (Some(t), Some(scope)) = (entry.trait_def, scope.as_deref())
                    && !scope.contains(&t)
                {
                    continue;
                }
                let member = self.member_named(&entry, name);
                // A trait `impl` may leave the method to the trait's default.
                let default = match (member, entry.trait_def) {
                    (None, Some(t)) => self.trait_member(t, name),
                    _ => None,
                };
                if member.is_none() && default.is_none() {
                    continue;
                }
                let mut inst = Inst {
                    impl_index: Some(index),
                    trait_def: entry.trait_def,
                    ..Inst::default()
                };
                if !self.probe(|c| c.match_impl(&entry, ty, &mut inst, 0)) {
                    continue;
                }
                inst.self_ty = Some(ty);
                if let Some(written) = entry.trait_ty
                    && let Some(t) = entry.trait_def
                {
                    self.bind_trait_args(written, t, &mut inst);
                }
                let def = match member {
                    Some(item) => DefId {
                        file: entry.def.file,
                        item,
                    },
                    None => default?,
                };
                return Some(Found { def, inst });
            }
        }
        // A primitive's built-in traits give no routines here.
        None
    }

    /// The traits in `scope` (all, if `None`) whose `impl` for `ty` gives
    /// `name`, when no inherent `impl` does. Nothing stays bound.
    fn traits_giving(
        &mut self,
        ty: TyId,
        name: Symbol,
        candidates: &[usize],
        scope: Option<&[DefId]>,
    ) -> Vec<DefId> {
        let mut found: Vec<DefId> = Vec::new();
        let mut inherent = false;
        for &index in candidates {
            let entry = self.b.impls.all[index].clone();
            let gives = self.member_named(&entry, name).is_some()
                || entry
                    .trait_def
                    .is_some_and(|t| self.trait_member(t, name).is_some());
            if !gives {
                continue;
            }
            if let (Some(t), Some(scope)) = (entry.trait_def, scope)
                && !scope.contains(&t)
            {
                continue;
            }
            let mut matched = false;
            self.probe(|c| {
                let mut inst = Inst::default();
                matched = c.match_impl(&entry, ty, &mut inst, 0);
                false
            });
            if !matched {
                continue;
            }
            match entry.trait_def {
                None => inherent = true,
                Some(t) if !found.contains(&t) => found.push(t),
                Some(_) => {}
            }
        }
        if inherent { Vec::new() } else { found }
    }

    /// For a trait built by a `fn`, `From(T)` in `impl From(T) for ..`:
    /// binds the `fn`'s parameters to the arguments written, for the
    /// trait's own members.
    fn bind_trait_args(&mut self, written: TyId, trait_def: DefId, inst: &mut Inst) {
        let written = self.inst(written, inst);
        if let TyKind::Apply { args, .. } = self.kind(written) {
            for (i, arg) in args.iter().enumerate() {
                if let TyArg::Ty(t) = *arg {
                    inst.const_params
                        .insert((trait_def, crate::program::to_index(i)), t);
                }
            }
        }
    }

    /// A member of a generic parameter's bound, or of a `dyn` type's
    /// traits, with `Self` the type at hand.
    fn lookup_in_bounds(&mut self, bounds: &[TyId], ty: TyId, name: Symbol) -> Option<Found> {
        for &bound in bounds {
            for t in self.bound_traits(bound) {
                let Some(trait_def) = self.trait_def_of(t) else {
                    continue;
                };
                if let Some(found) = self.member_in_trait(trait_def, t, ty, name, 0) {
                    return Some(found);
                }
            }
        }
        None
    }

    fn member_in_trait(
        &mut self,
        trait_def: DefId,
        trait_ty: TyId,
        ty: TyId,
        name: Symbol,
        depth: u32,
    ) -> Option<Found> {
        if depth > MAX_BOUND_DEPTH {
            return None;
        }
        if let Some(def) = self.trait_member(trait_def, name) {
            let mut inst = Inst {
                self_ty: Some(ty),
                trait_def: Some(trait_def),
                ..Inst::default()
            };
            self.bind_trait_args(trait_ty, trait_def, &mut inst);
            return Some(Found { def, inst });
        }
        let (_, supers) = self.b.trait_parts(trait_def);
        for s in supers {
            for t in self.bound_traits(s) {
                let Some(d) = self.trait_def_of(t) else {
                    continue;
                };
                if let Some(found) = self.member_in_trait(d, t, ty, name, depth + 1) {
                    return Some(found);
                }
            }
        }
        None
    }

    /// The routine member `name` of the trait `def`.
    pub(super) fn trait_member(&mut self, def: DefId, name: Symbol) -> Option<DefId> {
        let (members, _) = self.b.trait_parts(def);
        let hir = &self.b.program.file(def.file).hir;
        members
            .into_iter()
            .find(|&m| matches!(hir.item(m).kind, ItemKind::Routine(r) if r.name.name == name))
            .map(|item| DefId {
                file: def.file,
                item,
            })
    }

    fn member_named(&self, entry: &ImplEntry, name: Symbol) -> Option<ItemId> {
        let hir = &self.b.program.file(entry.def.file).hir;
        entry
            .members
            .iter()
            .copied()
            .find(|&m| matches!(hir.item(m).kind, ItemKind::Routine(r) if r.name.name == name))
    }

    /// The parameter types, the receiver's (if the routine takes `self`),
    /// and the return type of the routine `found` names, with its
    /// substitution and fresh variables for its own generic parameters.
    /// `found`'s receiver, parameters and result. Used at `at`, the `impl`
    /// it was found in and the bounds of its own generic parameters are
    /// checked and recorded there once inference is done (B4.6).
    pub(super) fn found_signature(
        &mut self,
        found: &Found,
        at: Option<ExprId>,
    ) -> Option<(Option<TyId>, Vec<TyId>, TyId)> {
        let sig = self.b.table.routines.get(&found.def)?.clone();
        let mut inst = found.inst.clone();
        self.fresh_generics(found.def, &mut inst);
        if let Some(at) = at {
            self.want_found(at, found, &inst, &sig);
        }
        let self_ty = inst.self_ty;
        let mut receiver = None;
        let mut params = Vec::new();
        for p in &sig.params {
            match p {
                ParamSig::SelfShort(mode) => {
                    let s = self_ty.unwrap_or_else(|| self.intern(TyKind::Unknown));
                    receiver = Some(match mode {
                        cyallo_hir::hir::SelfMode::Value => s,
                        mode => self.intern(TyKind::Ref {
                            region: crate::types::Region::Elided,
                            mutable: *mode == cyallo_hir::hir::SelfMode::RefMut,
                            inner: s,
                        }),
                    });
                }
                ParamSig::SelfTyped(t) => receiver = Some(self.inst(*t, &inst)),
                ParamSig::Value(t) => params.push(self.inst(*t, &inst)),
                ParamSig::Const { ty, .. } => params.push(self.inst(*ty, &inst)),
                ParamSig::Lifetime(_) => {}
            }
        }
        let ret = self.inst(sig.ret, &inst);
        Some((receiver, params, ret))
    }

    /// What a member found by lookup and used at `at` wants: the `impl` it
    /// was found in, and its own generic parameters' bounds.
    fn want_found(
        &mut self,
        at: ExprId,
        found: &Found,
        inst: &Inst,
        sig: &crate::types::RoutineSig,
    ) {
        if let Some(index) = found.inst.impl_index {
            self.bound_checks.push(super::BoundCheck {
                expr: at,
                of: super::super::ChosenFor::SelfType,
                ty: inst.self_ty.unwrap_or(TyId::NONE),
                wanted: super::Wanted::Known {
                    index,
                    inst: inst.clone(),
                },
            });
        }
        for (i, g) in sig.generics.iter().enumerate() {
            let &crate::types::GenericSig::Type {
                is_type: true,
                bound,
                name,
            } = g
            else {
                continue;
            };
            let index = crate::program::to_index(i);
            let Some(&var) = inst.params.get(&(found.def, index)) else {
                continue;
            };
            let bound = bound.map(|b| self.inst(b, inst));
            self.bound_checks.push(super::BoundCheck {
                expr: at,
                of: super::super::ChosenFor::Param(index),
                ty: var,
                wanted: super::Wanted::Bound { bound, param: name },
            });
        }
    }

    /// A call of a trait member, as `Try::branch(x)`: `Self` and the trait's
    /// parameters come from the arguments, then the `impl` found refines the
    /// result. The arguments are checked in this small frame, since `?`
    /// nests through here once per level.
    pub(super) fn trait_member_call(
        &mut self,
        expr: ExprId,
        trait_def: DefId,
        member: DefId,
        args: &[ExprId],
        expected: Option<TyId>,
    ) -> TyId {
        let Some(call) = self.trait_call_start(trait_def, member) else {
            return self.unknown();
        };
        self.want_self_impl(expr, trait_def, &call);
        if let Some(e) = expected {
            self.coerces(call.ret, e);
        }
        if call.params.len() != args.len() {
            self.b.errors.push(crate::error::AirError::ArgumentCount {
                file: self.file,
                span: self.span(expr),
                expected: crate::program::to_index(call.params.len()),
                found: crate::program::to_index(args.len()),
            });
        }
        let mut typed = Vec::with_capacity(args.len());
        for (i, &arg) in args.iter().enumerate() {
            match call.params.get(i) {
                Some(&p) => {
                    // The receiver may be a value where `&self` is taken.
                    let found = self.expr(arg, Some(p));
                    let span = self.span(arg);
                    self.coercing = Some(arg);
                    self.coerce(found, p, span);
                    typed.push((arg, found, p));
                }
                None => {
                    self.expr(arg, None);
                }
            }
        }
        if self.pure.is_some() {
            let kind = self
                .b
                .table
                .routines
                .get(&member)
                .map_or(crate::types::RoutineKind::Fn, |s| s.kind);
            self.note_call(expr, None, kind, Some(member), &typed);
        }
        let ret = call.ret;
        self.trait_call_finish(trait_def, member, &call);
        ret
    }

    /// B4.6: the `impl` chosen for `Self` at `expr`, once it is known.
    /// Kept out of [`Self::trait_member_call`], which recurses.
    #[inline(never)]
    fn want_self_impl(&mut self, expr: ExprId, trait_def: DefId, call: &TraitCall) {
        self.bound_checks.push(super::BoundCheck {
            expr,
            of: super::super::ChosenFor::SelfType,
            ty: call.self_var,
            wanted: super::Wanted::Impl {
                trait_def,
                asked: call.inst.clone(),
            },
        });
    }

    /// The member's signature with `Self` and the trait's parameters as
    /// fresh variables.
    #[inline(never)]
    fn trait_call_start(&mut self, trait_def: DefId, member: DefId) -> Option<Box<TraitCall>> {
        let self_var = self.fresh(VarKind::Any);
        let mut inst = Inst {
            self_ty: Some(self_var),
            trait_def: Some(trait_def),
            ..Inst::default()
        };
        // A trait built by a `fn`: its parameters are not known yet.
        if let ItemKind::Routine(r) = self
            .b
            .program
            .file(trait_def.file)
            .hir
            .item(trait_def.item)
            .kind
        {
            let n = self.b.program.file(trait_def.file).hir.list(r.params).len();
            for i in 0..n {
                let v = self.fresh(VarKind::Any);
                inst.const_params
                    .insert((trait_def, crate::program::to_index(i)), v);
            }
        }
        let found = Found { def: member, inst };
        let (receiver, params, ret) = self.found_signature(&found, None)?;
        let params = receiver.into_iter().chain(params).collect();
        Some(Box::new(TraitCall {
            self_var,
            inst: found.inst,
            params,
            ret,
        }))
    }

    /// Now `Self` is known: the `impl`'s own signature, where it has the
    /// member, says more (its associated `const`s are concrete). For a
    /// `Self` and trait arguments with no variable left, as `?` mostly
    /// makes, the answer is kept for every body.
    #[inline(never)]
    fn trait_call_finish(&mut self, trait_def: DefId, member: DefId, call: &TraitCall) {
        let s = self.shallow(call.self_var);
        let key = match (self.settled(s), self.trait_as_asked(trait_def, &call.inst)) {
            (Some(s), Some(asked)) => self.settled(asked).map(|asked| (member, s, asked)),
            _ => None,
        };
        if let Some(key) = key
            && let Some(&cached) = self.b.trait_calls.get(&key)
        {
            if let Some(ret) = cached {
                self.unify(call.ret, ret);
            }
            return;
        }
        let found = self.impl_ret(trait_def, member, s, &call.inst);
        if let Some(ret) = found {
            self.unify(call.ret, ret);
        }
        if let Some(key) = key {
            match found {
                None => {
                    self.b.trait_calls.insert(key, None);
                }
                Some(ret) => {
                    if let Some(ret) = self.settled(ret) {
                        self.b.trait_calls.insert(key, Some(ret));
                    }
                }
            }
        }
    }

    /// What the `impl` of `trait_def` for `s` says `member` gives.
    fn impl_ret(&mut self, trait_def: DefId, member: DefId, s: TyId, asked: &Inst) -> Option<TyId> {
        let ItemKind::Routine(r) = self.b.program.file(member.file).hir.item(member.item).kind
        else {
            return None;
        };
        let name = r.name.name;
        let (index, mut inst) = self.impl_for(s, trait_def, asked)?;
        let entry = self.b.impls.all[index].clone();
        inst.trait_def = Some(trait_def);
        let def = match self.member_named(&entry, name) {
            Some(item) => DefId {
                file: entry.def.file,
                item,
            },
            None => member,
        };
        let (_, _, ret) = self.found_signature(&Found { def, inst }, None)?;
        Some(ret)
    }

    /// `ty` with its bound variables put in, if no unbound one is left.
    fn settled(&mut self, ty: TyId) -> Option<TyId> {
        let mut unbound = false;
        let out = self.settle(ty, &mut unbound, 0);
        (!unbound).then_some(out)
    }

    fn settle(&mut self, ty: TyId, unbound: &mut bool, depth: u32) -> TyId {
        if !self.b.table.has_var(ty) {
            return ty;
        }
        if depth > crate::types::MAX_NESTING {
            *unbound = true;
            return ty;
        }
        if let TyKind::Var(id) = self.kind(ty) {
            return match self.var(id).and_then(|i| self.vars[i].bound) {
                Some(bound) => self.settle(bound, unbound, depth + 1),
                None => {
                    *unbound = true;
                    ty
                }
            };
        }
        self.map(ty, &mut |c, t| Some(c.settle(t, unbound, depth + 1)))
    }

    /// The trait as this call asks for it: `FromResidual(R)` with `R` the
    /// call's variable.
    fn trait_as_asked(&mut self, trait_def: DefId, inst: &Inst) -> Option<TyId> {
        match self
            .b
            .program
            .file(trait_def.file)
            .hir
            .item(trait_def.item)
            .kind
        {
            ItemKind::Routine(r) => {
                let n = self.b.program.file(trait_def.file).hir.list(r.params).len();
                let args = (0..n)
                    .map(|i| {
                        let v = inst
                            .const_params
                            .get(&(trait_def, crate::program::to_index(i)))
                            .copied()
                            .unwrap_or_else(|| self.intern(TyKind::Unknown));
                        TyArg::Ty(v)
                    })
                    .collect();
                Some(self.intern(TyKind::Apply {
                    def: trait_def,
                    args,
                }))
            }
            _ => Some(self.intern(TyKind::Named(trait_def))),
        }
    }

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
        for index in self.candidates(ty) {
            let entry = self.b.impls.all[index].clone();
            if entry.trait_def != Some(trait_def) {
                continue;
            }
            let mut inst = Inst {
                impl_index: Some(index),
                ..Inst::default()
            };
            let ok = self.probe(|c| {
                if !c.match_impl(&entry, ty, &mut inst, 0) {
                    return false;
                }
                match (entry.trait_ty, want) {
                    (Some(written), Some(want)) => {
                        let mine = c.inst(written, &inst);
                        c.unify(mine, want)
                    }
                    _ => true,
                }
            });
            if ok {
                inst.self_ty = Some(ty);
                return Some((index, inst));
            }
        }
        None
    }

    /// The type an associated item path starts with: `Point` in
    /// `Point::new`, `i32` in `i32::MAX`, or `Self`.
    pub(super) fn path_base(&mut self, expr: ExprId) -> Option<(TyId, Symbol)> {
        let hir = &self.b.program.file(self.file).hir;
        let ExprKind::Path(cyallo_hir::hir::PathRef::Written(path)) = hir.expr(expr).kind else {
            return None;
        };
        let segments = hir.list(path.segments);
        let (last, rest) = segments.split_last()?;
        let SegmentName::Ident(name) = last.name else {
            return None;
        };
        if rest.len() != 1 {
            return None;
        }
        let base = match rest[0].name {
            SegmentName::SelfType => self.self_ty?,
            SegmentName::Ident(sym) => {
                if let Some(&p) = self.b.primitives.get(&sym) {
                    self.prim(p)
                } else {
                    // A named type, or a generic parameter of this routine.
                    match self.b.resolution.exprs.get(&(self.file, expr)) {
                        Some(Res::Deferred { base: Some(def) }) => {
                            let def = *def;
                            match self.b.program.file(def.file).hir.item(def.item).kind {
                                ItemKind::Const { .. } => self.intern(TyKind::Named(def)),
                                ItemKind::Routine(r) => {
                                    let n = self.b.program.file(def.file).hir.list(r.params).len();
                                    let args = (0..n)
                                        .map(|_| TyArg::Ty(self.fresh(VarKind::Any)))
                                        .collect();
                                    self.intern(TyKind::Apply { def, args })
                                }
                                _ => return None,
                            }
                        }
                        _ => {
                            let def = self.def;
                            let generics =
                                match self.b.program.file(def.file).hir.item(def.item).kind {
                                    ItemKind::Routine(r) => r.generics,
                                    _ => return None,
                                };
                            let index = self
                                .b
                                .program
                                .file(def.file)
                                .hir
                                .list(generics)
                                .iter()
                                .position(|g| matches!(g.kind, cyallo_hir::hir::GenericParamKind::Type { name, .. } if name.name == sym))?;
                            self.intern(TyKind::Param {
                                def,
                                index: crate::program::to_index(index),
                            })
                        }
                    }
                }
            }
            _ => return None,
        };
        Some((base, name))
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
            for b in self.bounds_of(def, index) {
                if self.trait_includes(b, trait_def, 0) {
                    return Some(match self.project(left, output, Some(trait_def)) {
                        Some(t) => t,
                        None => self.fresh(VarKind::Any),
                    });
                }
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
                    let shown = self.b.table.display(self.b.program, entry.self_ty);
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
                name: self.b.program.name(r.name.name),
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
